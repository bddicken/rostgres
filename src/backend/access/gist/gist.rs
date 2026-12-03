/*-------------------------------------------------------------------------
 *
 * gist.rs
 *	  interface routines for the postgres GiST index access method.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/gist/gist.rs
 *
 * Ported from gist.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memmove, memset};
use pg_sys::*;

pg_check_decl!(gisthandler(_));
pg_check_decl!(createTempGistContext());
pg_check_decl!(gistbuildempty(_));
pg_check_decl!(gistinsert(_, _, _, _, _, _, _, _));
pg_check_decl!(gistplacetopage(_, _, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(gistdoinsert(_, _, _, _, _, _));
pg_check_decl!(gistSplit(_, _, _, _, _));
pg_check_decl!(initGISTstate(_));
pg_check_decl!(freeGISTstate(_));

/* non-export function prototypes */
/* (Rust needs no prototypes; the functions are defined below in the C's order.) */

/*
 * #define ROTATEDIST(d) do { \
 *	SplitPageLayout *tmp = palloc0_object(SplitPageLayout); \
 *	tmp->block.blkno = InvalidBlockNumber;	\
 *	tmp->buffer = InvalidBuffer;	\
 *	tmp->next = (d); \
 *	(d)=tmp; \
 * } while(0)
 *
 * The macro takes the list head as an lvalue; the function takes its address.
 */
#[inline(always)]
unsafe fn ROTATEDIST(d: *mut *mut SplitPageLayout) {
    let tmp: *mut SplitPageLayout = palloc0_object::<SplitPageLayout>();
    (*tmp).block.blkno = InvalidBlockNumber;
    (*tmp).buffer = InvalidBuffer;
    (*tmp).next = *d;
    *d = tmp;
}

/* &a[i] for an array member reached through a pointer */
#[inline(always)]
unsafe fn elem<T, const N: usize>(a: *mut [T; N], i: c_int) -> *mut T {
    a.cast::<T>().offset(i as isize)
}

/*
 * GiST handler function: return IndexAmRoutine with access method parameters
 * and callbacks.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn gisthandler(fcinfo: FunctionCallInfo) -> Datum {
    static amroutine: IndexAmRoutine = IndexAmRoutine {
        type_: T_IndexAmRoutine,
        amstrategies: 0,
        amsupport: GISTNProcs as uint16,
        amoptsprocnum: GIST_OPTIONS_PROC as uint16,
        amcanorder: false,
        amcanorderbyop: true,
        amcanhash: false,
        amconsistentequality: false,
        amconsistentordering: false,
        amcanbackward: false,
        amcanunique: false,
        amcanmulticol: true,
        amoptionalkey: true,
        amsearcharray: false,
        amsearchnulls: true,
        amstorage: true,
        amclusterable: true,
        ampredlocks: true,
        amcanparallel: false,
        amcanbuildparallel: false,
        amcaninclude: true,
        amusemaintenanceworkmem: false,
        amsummarizing: false,
        amparallelvacuumoptions: (VACUUM_OPTION_PARALLEL_BULKDEL
            | VACUUM_OPTION_PARALLEL_COND_CLEANUP) as uint8,
        amkeytype: InvalidOid,

        ambuild: Some(gistbuild),
        ambuildempty: Some(gistbuildempty),
        aminsert: Some(gistinsert),
        aminsertcleanup: None,
        ambulkdelete: Some(gistbulkdelete),
        amvacuumcleanup: Some(gistvacuumcleanup),
        amcanreturn: Some(gistcanreturn),
        amcostestimate: Some(gistcostestimate),
        amgettreeheight: None,
        amoptions: Some(gistoptions),
        amproperty: Some(gistproperty),
        ambuildphasename: None,
        amvalidate: Some(gistvalidate),
        amadjustmembers: Some(gistadjustmembers),
        ambeginscan: Some(gistbeginscan),
        amrescan: Some(gistrescan),
        amgettuple: Some(gistgettuple),
        amgetbitmap: Some(gistgetbitmap),
        amendscan: Some(gistendscan),
        ammarkpos: None,
        amrestrpos: None,
        amestimateparallelscan: None,
        aminitparallelscan: None,
        amparallelrescan: None,
        amtranslatestrategy: None,
        amtranslatecmptype: Some(gisttranslatecmptype),
    };

    PointerGetDatum(&raw const amroutine)
}

/*
 * Create and return a temporary memory context for use by GiST. We
 * _always_ invoke user-provided methods in a temporary memory
 * context, so that memory leaks in those functions cannot cause
 * problems. Also, we use some additional temporary contexts in the
 * GiST code itself, to avoid the need to do some awkward manual
 * memory management.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn createTempGistContext() -> MemoryContext {
    AllocSetContextCreate(
        CurrentMemoryContext,
        c"GiST temporary context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    )
}

/*
 *	gistbuildempty() -- build an empty gist index in the initialization fork
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistbuildempty(index: Relation) {
    let buffer: Buffer;

    /* Initialize the root page */
    buffer = ExtendBufferedRel(
        BMR_REL(index),
        INIT_FORKNUM,
        null_mut(),
        (EB_SKIP_EXTENSION_LOCK | EB_LOCK_FIRST) as uint32,
    );

    /* Initialize and xlog buffer */
    START_CRIT_SECTION();
    GISTInitBuffer(buffer, F_LEAF as uint32);
    MarkBufferDirty(buffer);
    log_newpage_buffer(buffer, true);
    END_CRIT_SECTION();

    /* Unlock and release the buffer */
    UnlockReleaseBuffer(buffer);
}

/*
 *	gistinsert -- wrapper for GiST tuple insertion.
 *
 *	  This is the public interface routine for tuple insertion in GiSTs.
 *	  It doesn't do any work; just locks the relation and passes the buck.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn gistinsert(
    r: Relation,
    values: *mut Datum,
    isnull: *mut bool,
    ht_ctid: ItemPointer,
    heapRel: Relation,
    checkUnique: IndexUniqueCheck,
    indexUnchanged: bool,
    indexInfo: *mut IndexInfo,
) -> bool {
    let mut giststate: *mut GISTSTATE = (*indexInfo).ii_AmCache as *mut GISTSTATE;
    let itup: IndexTuple;
    let mut oldCxt: MemoryContext;

    /* Initialize GISTSTATE cache if first call in this statement */
    if giststate.is_null() {
        oldCxt = MemoryContextSwitchTo((*indexInfo).ii_Context);
        giststate = initGISTstate(r);
        (*giststate).tempCxt = createTempGistContext();
        (*indexInfo).ii_AmCache = giststate.cast();
        MemoryContextSwitchTo(oldCxt);
    }

    oldCxt = MemoryContextSwitchTo((*giststate).tempCxt);

    itup = gistFormTuple(giststate, r, values, isnull, true);
    (*itup).t_tid = *ht_ctid;

    gistdoinsert(r, itup, 0, giststate, heapRel, false);

    /* cleanup */
    MemoryContextSwitchTo(oldCxt);
    MemoryContextReset((*giststate).tempCxt);

    false
}

/*
 * Place tuples from 'itup' to 'buffer'. If 'oldoffnum' is valid, the tuple
 * at that offset is atomically removed along with inserting the new tuples.
 * This is used to replace a tuple with a new one.
 *
 * If 'leftchildbuf' is valid, we're inserting the downlink for the page
 * to the right of 'leftchildbuf', or updating the downlink for 'leftchildbuf'.
 * F_FOLLOW_RIGHT flag on 'leftchildbuf' is cleared and NSN is set.
 *
 * If 'markfollowright' is true and the page is split, the left child is
 * marked with F_FOLLOW_RIGHT flag. That is the normal case. During buffered
 * index build, however, there is no concurrent access and the page splitting
 * is done in a slightly simpler fashion, and false is passed.
 *
 * If there is not enough room on the page, it is split. All the split
 * pages are kept pinned and locked and returned in *splitinfo, the caller
 * is responsible for inserting the downlinks for them. However, if
 * 'buffer' is the root page and it needs to be split, gistplacetopage()
 * performs the split as one atomic operation, and *splitinfo is set to NIL.
 * In that case, we continue to hold the root page locked, and the child
 * pages are released; note that new tuple(s) are *not* on the root page
 * but in one of the new child pages.
 *
 * If 'newblkno' is not NULL, returns the block number of page the first
 * new/updated tuple was inserted to. Usually it's the given page, but could
 * be its right sibling if the page was split.
 *
 * Returns 'true' if the page was split, 'false' otherwise.
 */
#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* the C's initializers and stores */
pub unsafe extern "C" fn gistplacetopage(
    rel: Relation,
    freespace: Size,
    giststate: *mut GISTSTATE,
    buffer: Buffer,
    itup: *mut IndexTuple,
    ntup: c_int,
    oldoffnum: OffsetNumber,
    newblkno: *mut BlockNumber,
    leftchildbuf: Buffer,
    splitinfo: *mut *mut List,
    markfollowright: bool,
    heapRel: Relation,
    is_build: bool,
) -> bool {
    pg_func!(gistplacetopage);
    let blkno: BlockNumber = BufferGetBlockNumber(buffer);
    let page: Page = BufferGetPage(buffer);
    let is_leaf: bool = GistPageIsLeaf(page) != 0;
    let recptr: XLogRecPtr;
    let mut is_split: bool;

    /*
     * Refuse to modify a page that's incompletely split. This should not
     * happen because we finish any incomplete splits while we walk down the
     * tree. However, it's remotely possible that another concurrent inserter
     * splits a parent page, and errors out before completing the split. We
     * will just throw an error in that case, and leave any split we had in
     * progress unfinished too. The next insert that comes along will clean up
     * the mess.
     */
    if GistFollowRight(page) != 0 {
        elog!(ERROR, "concurrent GiST page split was incomplete");
    }

    /* should never try to insert to a deleted page */
    Assert!(GistPageIsDeleted(page) == 0);

    *splitinfo = NIL;

    /*
     * if isupdate, remove old key: This node's key has been modified, either
     * because a child split occurred or because we needed to adjust our key
     * for an insert in a child node. Therefore, remove the old version of
     * this node's key.
     *
     * for WAL replay, in the non-split case we handle this by setting up a
     * one-element todelete array; in the split case, it's handled implicitly
     * because the tuple vector passed to gistSplit won't include this tuple.
     */
    is_split = gistnospace(page, itup, ntup, oldoffnum, freespace);

    /*
     * If leaf page is full, try at first to delete dead tuples. And then
     * check again.
     */
    if is_split && GistPageIsLeaf(page) != 0 && GistPageHasGarbage(page) != 0 {
        gistprunepage(rel, page, buffer, heapRel);
        is_split = gistnospace(page, itup, ntup, oldoffnum, freespace);
    }

    if is_split {
        /* no space for insertion */
        let mut itvec: *mut IndexTuple;
        let mut tlen: c_int = 0; /* uninitialized in the C */
        let mut dist: *mut SplitPageLayout = null_mut();
        let mut ptr: *mut SplitPageLayout;
        let mut oldrlink: BlockNumber = InvalidBlockNumber;
        let mut oldnsn: GistNSN = InvalidXLogRecPtr as GistNSN;
        let mut rootpg: SplitPageLayout = zeroed(); /* uninitialized in the C */
        let is_rootsplit: bool;
        let mut npage: c_int;

        is_rootsplit = blkno == GIST_ROOT_BLKNO as BlockNumber;

        /*
         * Form index tuples vector to split. If we're replacing an old tuple,
         * remove the old version from the vector.
         */
        itvec = gistextractpage(page, &raw mut tlen);
        if OffsetNumberIsValid(oldoffnum) {
            /* on inner page we should remove old tuple */
            let pos: c_int = oldoffnum as c_int - FirstOffsetNumber as c_int;

            tlen -= 1;
            if pos != tlen {
                memmove(
                    itvec.offset(pos as isize).cast(),
                    itvec.offset(pos as isize).add(1).cast(),
                    size_of::<IndexTuple>().wrapping_mul((tlen - pos) as usize),
                );
            }
        }
        itvec = gistjoinvector(itvec, &raw mut tlen, itup, ntup);
        dist = gistSplit(rel, page, itvec, tlen, giststate);

        /*
         * Check that split didn't produce too many pages.
         */
        npage = 0;
        ptr = dist;
        while !ptr.is_null() {
            npage += 1;
            ptr = (*ptr).next;
        }
        /* in a root split, we'll add one more page to the list below */
        if is_rootsplit {
            npage += 1;
        }
        if npage > GIST_MAX_SPLIT_PAGES {
            elog!(
                ERROR,
                "GiST page split into too many halves (%d, maximum %d)",
                npage,
                GIST_MAX_SPLIT_PAGES
            );
        }

        /*
         * Set up pages to work with. Allocate new buffers for all but the
         * leftmost page. The original page becomes the new leftmost page, and
         * is just replaced with the new contents.
         *
         * For a root-split, allocate new buffers for all child pages, the
         * original page is overwritten with new root page containing
         * downlinks to the new child pages.
         */
        ptr = dist;
        if !is_rootsplit {
            /* save old rightlink and NSN */
            oldrlink = (*GistPageGetOpaque(page)).rightlink;
            oldnsn = GistPageGetNSN(page);

            (*dist).buffer = buffer;
            (*dist).block.blkno = BufferGetBlockNumber(buffer);
            (*dist).page = PageGetTempPageCopySpecial(BufferGetPage(buffer));

            /* clean all flags except F_LEAF */
            (*GistPageGetOpaque((*dist).page)).flags = (if is_leaf { F_LEAF } else { 0 }) as uint16;

            ptr = (*ptr).next;
        }
        while !ptr.is_null() {
            /* Allocate new page */
            (*ptr).buffer = gistNewBuffer(rel, heapRel);
            GISTInitBuffer((*ptr).buffer, (if is_leaf { F_LEAF } else { 0 }) as uint32);
            (*ptr).page = BufferGetPage((*ptr).buffer);
            (*ptr).block.blkno = BufferGetBlockNumber((*ptr).buffer);
            PredicateLockPageSplit(
                rel,
                BufferGetBlockNumber(buffer),
                BufferGetBlockNumber((*ptr).buffer),
            );
            ptr = (*ptr).next;
        }

        /*
         * Now that we know which blocks the new pages go to, set up downlink
         * tuples to point to them.
         */
        ptr = dist;
        while !ptr.is_null() {
            ItemPointerSetBlockNumber(&raw mut (*(*ptr).itup).t_tid, (*ptr).block.blkno);
            GistTupleSetValid((*ptr).itup);
            ptr = (*ptr).next;
        }

        /*
         * If this is a root split, we construct the new root page with the
         * downlinks here directly, instead of requiring the caller to insert
         * them. Add the new root page to the list along with the child pages.
         */
        if is_rootsplit {
            let downlinks: *mut IndexTuple;
            let mut ndownlinks: c_int = 0;
            let mut i: c_int;

            rootpg.buffer = buffer;
            rootpg.page = PageGetTempPageCopySpecial(BufferGetPage(rootpg.buffer));
            (*GistPageGetOpaque(rootpg.page)).flags = 0;

            /* Prepare a vector of all the downlinks */
            ptr = dist;
            while !ptr.is_null() {
                ndownlinks += 1;
                ptr = (*ptr).next;
            }
            downlinks = palloc_array::<IndexTuple>(ndownlinks as Size);
            i = 0;
            ptr = dist;
            while !ptr.is_null() {
                *downlinks.offset(i as isize) = (*ptr).itup;
                i += 1;
                ptr = (*ptr).next;
            }

            rootpg.block.blkno = GIST_ROOT_BLKNO as BlockNumber;
            rootpg.block.num = ndownlinks;
            rootpg.list = gistfillitupvec(downlinks, ndownlinks, &raw mut rootpg.lenlist);
            rootpg.itup = null_mut();

            rootpg.next = dist;
            dist = &raw mut rootpg;
        } else {
            /* Prepare split-info to be returned to caller */
            ptr = dist;
            while !ptr.is_null() {
                let si: *mut GISTPageSplitInfo = palloc_object::<GISTPageSplitInfo>();

                (*si).buf = (*ptr).buffer;
                (*si).downlink = (*ptr).itup;
                *splitinfo = lappend(*splitinfo, si.cast());
                ptr = (*ptr).next;
            }
        }

        /*
         * Fill all pages. All the pages are new, ie. freshly allocated empty
         * pages, or a temporary copy of the old page.
         */
        ptr = dist;
        while !ptr.is_null() {
            let mut data: *mut c_char = (*ptr).list as *mut c_char;

            let mut i: c_int = 0;
            while i < (*ptr).block.num {
                let thistup: IndexTuple = data as IndexTuple;

                if PageAddItem(
                    (*ptr).page,
                    data,
                    IndexTupleSize(thistup),
                    (i + FirstOffsetNumber as c_int) as OffsetNumber,
                    false,
                    false,
                ) == InvalidOffsetNumber
                {
                    elog!(
                        ERROR,
                        "failed to add item to index page in \"%s\"",
                        RelationGetRelationName(rel)
                    );
                }

                /*
                 * If this is the first inserted/updated tuple, let the caller
                 * know which page it landed on.
                 */
                if !newblkno.is_null()
                    && ItemPointerEquals(&raw mut (*thistup).t_tid, &raw mut (**itup).t_tid)
                {
                    *newblkno = (*ptr).block.blkno;
                }

                data = data.add(IndexTupleSize(thistup));
                i += 1;
            }

            /* Set up rightlinks */
            if !(*ptr).next.is_null() && (*ptr).block.blkno != GIST_ROOT_BLKNO as BlockNumber {
                (*GistPageGetOpaque((*ptr).page)).rightlink = (*(*ptr).next).block.blkno;
            } else {
                (*GistPageGetOpaque((*ptr).page)).rightlink = oldrlink;
            }

            /*
             * Mark the all but the right-most page with the follow-right
             * flag. It will be cleared as soon as the downlink is inserted
             * into the parent, but this ensures that if we error out before
             * that, the index is still consistent. (in buffering build mode,
             * any error will abort the index build anyway, so this is not
             * needed.)
             */
            if !(*ptr).next.is_null() && !is_rootsplit && markfollowright {
                GistMarkFollowRight((*ptr).page);
            } else {
                GistClearFollowRight((*ptr).page);
            }

            /*
             * Copy the NSN of the original page to all pages. The
             * F_FOLLOW_RIGHT flags ensure that scans will follow the
             * rightlinks until the downlinks are inserted.
             */
            GistPageSetNSN((*ptr).page, oldnsn);
            ptr = (*ptr).next;
        }

        /*
         * gistXLogSplit() needs to WAL log a lot of pages, prepare WAL
         * insertion for that. NB: The number of pages and data segments
         * specified here must match the calculations in gistXLogSplit()!
         */
        if !is_build && RelationNeedsWAL(rel) {
            XLogEnsureRecordSpace(npage, 1 + npage * 2);
        }

        START_CRIT_SECTION();

        /*
         * Must mark buffers dirty before XLogInsert, even though we'll still
         * be changing their opaque fields below.
         */
        ptr = dist;
        while !ptr.is_null() {
            MarkBufferDirty((*ptr).buffer);
            ptr = (*ptr).next;
        }
        if BufferIsValid(leftchildbuf) {
            MarkBufferDirty(leftchildbuf);
        }

        /*
         * The first page in the chain was a temporary working copy meant to
         * replace the old page. Copy it over the old page.
         */
        PageRestoreTempPage((*dist).page, BufferGetPage((*dist).buffer));
        (*dist).page = BufferGetPage((*dist).buffer);

        /*
         * Write the WAL record.
         *
         * If we're building a new index, however, we don't WAL-log changes
         * yet. The LSN-NSN interlock between parent and child requires that
         * LSNs never move backwards, so set the LSNs to a value that's
         * smaller than any real or fake unlogged LSN that might be generated
         * later. (There can't be any concurrent scans during index build, so
         * we don't need to be able to detect concurrent splits yet.)
         */
        if is_build {
            recptr = GistBuildLSN;
        } else if RelationNeedsWAL(rel) {
            recptr = gistXLogSplit(
                is_leaf,
                dist,
                oldrlink,
                oldnsn,
                leftchildbuf,
                markfollowright,
            );
        } else {
            recptr = XLogGetFakeLSN(rel);
        }

        ptr = dist;
        while !ptr.is_null() {
            PageSetLSN((*ptr).page, recptr);
            ptr = (*ptr).next;
        }

        /*
         * Return the new child buffers to the caller.
         *
         * If this was a root split, we've already inserted the downlink
         * pointers, in the form of a new root page. Therefore we can release
         * all the new buffers, and keep just the root page locked.
         */
        if is_rootsplit {
            ptr = (*dist).next;
            while !ptr.is_null() {
                UnlockReleaseBuffer((*ptr).buffer);
                ptr = (*ptr).next;
            }
        }
    } else {
        /*
         * Enough space.  We always get here if ntup==0.
         */
        START_CRIT_SECTION();

        /*
         * Delete old tuple if any, then insert new tuple(s) if any.  If
         * possible, use the fast path of PageIndexTupleOverwrite.
         */
        if OffsetNumberIsValid(oldoffnum) {
            if ntup == 1 {
                /* One-for-one replacement, so use PageIndexTupleOverwrite */
                if !PageIndexTupleOverwrite(
                    page,
                    oldoffnum,
                    (*itup).cast::<c_void>(),
                    IndexTupleSize(*itup),
                ) {
                    elog!(
                        ERROR,
                        "failed to add item to index page in \"%s\"",
                        RelationGetRelationName(rel)
                    );
                }
            } else {
                /* Delete old, then append new tuple(s) to page */
                PageIndexTupleDelete(page, oldoffnum);
                gistfillbuffer(page, itup, ntup, InvalidOffsetNumber);
            }
        } else {
            /* Just append new tuples at the end of the page */
            gistfillbuffer(page, itup, ntup, InvalidOffsetNumber);
        }

        MarkBufferDirty(buffer);

        if BufferIsValid(leftchildbuf) {
            MarkBufferDirty(leftchildbuf);
        }

        if is_build {
            recptr = GistBuildLSN;
        } else if RelationNeedsWAL(rel) {
            let mut ndeloffs: OffsetNumber = 0;
            let mut deloffs: [OffsetNumber; 1] = [0; 1]; /* uninitialized in the C */

            if OffsetNumberIsValid(oldoffnum) {
                deloffs[0] = oldoffnum;
                ndeloffs = 1;
            }

            recptr = gistXLogUpdate(
                buffer,
                deloffs.as_mut_ptr(),
                ndeloffs as c_int,
                itup,
                ntup,
                leftchildbuf,
            );
        } else {
            recptr = XLogGetFakeLSN(rel);
        }
        PageSetLSN(page, recptr);

        if !newblkno.is_null() {
            *newblkno = blkno;
        }
    }

    /*
     * If we inserted the downlink for a child page, set NSN and clear
     * F_FOLLOW_RIGHT flag on the left child, so that concurrent scans know to
     * follow the rightlink if and only if they looked at the parent page
     * before we inserted the downlink.
     *
     * Note that we do this *after* writing the WAL record. That means that
     * the possible full page image in the WAL record does not include these
     * changes, and they must be replayed even if the page is restored from
     * the full page image. There's a chicken-and-egg problem: if we updated
     * the child pages first, we wouldn't know the recptr of the WAL record
     * we're about to write.
     */
    if BufferIsValid(leftchildbuf) {
        let leftpg: Page = BufferGetPage(leftchildbuf);

        GistPageSetNSN(leftpg, recptr);
        GistClearFollowRight(leftpg);

        PageSetLSN(leftpg, recptr);
    }

    END_CRIT_SECTION();

    is_split
}

/*
 * Workhorse routine for doing insertion into a GiST index. Note that
 * this routine assumes it is invoked in a short-lived memory context,
 * so it does not bother releasing palloc'd allocations.
 */
#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* the C's initializers and stores */
pub unsafe extern "C" fn gistdoinsert(
    r: Relation,
    itup: IndexTuple,
    freespace: Size,
    giststate: *mut GISTSTATE,
    heapRel: Relation,
    is_build: bool,
) {
    pg_func!(gistdoinsert);
    let mut iid: ItemId;
    let mut idxtuple: IndexTuple;
    let mut firststack: GISTInsertStack = zeroed(); /* uninitialized in the C */
    let mut stack: *mut GISTInsertStack;
    let mut state: GISTInsertState;
    let mut xlocked: bool = false;

    state = zeroed(); /* memset(&state, 0, sizeof(GISTInsertState)); */
    state.freespace = freespace;
    state.r = r;
    state.heapRel = heapRel;
    state.is_build = is_build;

    /* Start from the root */
    firststack.blkno = GIST_ROOT_BLKNO as BlockNumber;
    firststack.lsn = InvalidXLogRecPtr as GistNSN;
    firststack.retry_from_parent = false;
    firststack.parent = null_mut();
    firststack.downlinkoffnum = InvalidOffsetNumber;
    stack = &raw mut firststack;
    state.stack = stack;

    /*
     * Walk down along the path of smallest penalty, updating the parent
     * pointers with the key we're inserting as we go. If we crash in the
     * middle, the tree is consistent, although the possible parent updates
     * were a waste.
     */
    loop {
        /*
         * If we split an internal page while descending the tree, we have to
         * retry at the parent. (Normally, the LSN-NSN interlock below would
         * also catch this and cause us to retry. But LSNs are not updated
         * during index build.)
         */
        while (*stack).retry_from_parent {
            if xlocked {
                LockBuffer((*stack).buffer, GIST_UNLOCK);
            }
            xlocked = false;
            ReleaseBuffer((*stack).buffer);
            stack = (*stack).parent;
            state.stack = stack;
        }

        if !XLogRecPtrIsValid((*stack).lsn) {
            (*stack).buffer = ReadBuffer(state.r, (*stack).blkno);
        }

        /*
         * Be optimistic and grab shared lock first. Swap it for an exclusive
         * lock later if we need to update the page.
         */
        if !xlocked {
            LockBuffer((*stack).buffer, GIST_SHARE);
            gistcheckpage(state.r, (*stack).buffer);
        }

        (*stack).page = BufferGetPage((*stack).buffer);
        (*stack).lsn = if xlocked {
            PageGetLSN((*stack).page)
        } else {
            BufferGetLSNAtomic((*stack).buffer)
        };
        Assert!(!RelationNeedsWAL(state.r) || XLogRecPtrIsValid((*stack).lsn));

        /*
         * If this page was split but the downlink was never inserted to the
         * parent because the inserting backend crashed before doing that, fix
         * that now.
         */
        if GistFollowRight((*stack).page) != 0 {
            if !xlocked {
                LockBuffer((*stack).buffer, GIST_UNLOCK);
                LockBuffer((*stack).buffer, GIST_EXCLUSIVE);
                xlocked = true;
                /* someone might've completed the split when we unlocked */
                if GistFollowRight((*stack).page) == 0 {
                    continue;
                }
            }
            gistfixsplit(&raw mut state, giststate);

            UnlockReleaseBuffer((*stack).buffer);
            xlocked = false;
            stack = (*stack).parent;
            state.stack = stack;
            continue;
        }

        if ((*stack).blkno != GIST_ROOT_BLKNO as BlockNumber
            && (*(*stack).parent).lsn < GistPageGetNSN((*stack).page))
            || GistPageIsDeleted((*stack).page) != 0
        {
            /*
             * Concurrent split or page deletion detected. There's no
             * guarantee that the downlink for this page is consistent with
             * the tuple we're inserting anymore, so go back to parent and
             * rechoose the best child.
             */
            UnlockReleaseBuffer((*stack).buffer);
            xlocked = false;
            stack = (*stack).parent;
            state.stack = stack;
            continue;
        }

        if GistPageIsLeaf((*stack).page) == 0 {
            /*
             * This is an internal page so continue to walk down the tree.
             * Find the child node that has the minimum insertion penalty.
             */
            let childblkno: BlockNumber;
            let newtup: IndexTuple;
            let item: *mut GISTInsertStack;
            let downlinkoffnum: OffsetNumber;

            downlinkoffnum = gistchoose(state.r, (*stack).page, itup, giststate);
            iid = PageGetItemId((*stack).page, downlinkoffnum);
            idxtuple = PageGetItem((*stack).page, iid) as IndexTuple;
            childblkno = ItemPointerGetBlockNumber(&raw const (*idxtuple).t_tid);

            /*
             * Check that it's not a leftover invalid tuple from pre-9.1
             */
            if GistTupleIsInvalid(idxtuple) {
                ereport!(
                    ERROR,
                    errmsg!(
                        "index \"%s\" contains an inner tuple marked as invalid",
                        RelationGetRelationName(r)
                    ),
                    errdetail!(
                        "This is caused by an incomplete page split at crash recovery before upgrading to PostgreSQL 9.1."
                    ),
                    errhint!("Please REINDEX it.")
                );
            }

            /*
             * Check that the key representing the target child node is
             * consistent with the key we're inserting. Update it if it's not.
             */
            newtup = gistgetadjusted(state.r, idxtuple, itup, giststate);
            if !newtup.is_null() {
                /*
                 * Swap shared lock for an exclusive one. Beware, the page may
                 * change while we unlock/lock the page...
                 */
                if !xlocked {
                    LockBuffer((*stack).buffer, GIST_UNLOCK);
                    LockBuffer((*stack).buffer, GIST_EXCLUSIVE);
                    xlocked = true;
                    (*stack).page = BufferGetPage((*stack).buffer);

                    if PageGetLSN((*stack).page) != (*stack).lsn {
                        /* the page was changed while we unlocked it, retry */
                        continue;
                    }
                }

                /*
                 * Update the tuple.
                 *
                 * We still hold the lock after gistinserttuple(), but it
                 * might have to split the page to make the updated tuple fit.
                 * In that case the updated tuple might migrate to the other
                 * half of the split, so we have to go back to the parent and
                 * descend back to the half that's a better fit for the new
                 * tuple.
                 */
                if gistinserttuple(&raw mut state, stack, giststate, newtup, downlinkoffnum) {
                    /*
                     * If this was a root split, the root page continues to be
                     * the parent and the updated tuple went to one of the
                     * child pages, so we just need to retry from the root
                     * page.
                     */
                    if (*stack).blkno != GIST_ROOT_BLKNO as BlockNumber {
                        UnlockReleaseBuffer((*stack).buffer);
                        xlocked = false;
                        stack = (*stack).parent;
                        state.stack = stack;
                    }
                    continue;
                }
            }
            LockBuffer((*stack).buffer, GIST_UNLOCK);
            xlocked = false;

            /* descend to the chosen child */
            item = palloc0_object::<GISTInsertStack>();
            (*item).blkno = childblkno;
            (*item).parent = stack;
            (*item).downlinkoffnum = downlinkoffnum;
            stack = item;
            state.stack = stack;
        } else {
            /*
             * Leaf page. Insert the new key. We've already updated all the
             * parents on the way down, but we might have to split the page if
             * it doesn't fit. gistinserttuple() will take care of that.
             */

            /*
             * Swap shared lock for an exclusive one. Be careful, the page may
             * change while we unlock/lock the page...
             */
            if !xlocked {
                LockBuffer((*stack).buffer, GIST_UNLOCK);
                LockBuffer((*stack).buffer, GIST_EXCLUSIVE);
                xlocked = true;
                (*stack).page = BufferGetPage((*stack).buffer);
                (*stack).lsn = PageGetLSN((*stack).page);

                if (*stack).blkno == GIST_ROOT_BLKNO as BlockNumber {
                    /*
                     * the only page that can become inner instead of leaf is
                     * the root page, so for root we should recheck it
                     */
                    if GistPageIsLeaf((*stack).page) == 0 {
                        /*
                         * very rare situation: during unlock/lock index with
                         * number of pages = 1 was increased
                         */
                        LockBuffer((*stack).buffer, GIST_UNLOCK);
                        xlocked = false;
                        continue;
                    }

                    /*
                     * we don't need to check root split, because checking
                     * leaf/inner is enough to recognize split for root
                     */
                } else if (GistFollowRight((*stack).page) != 0
                    || (*(*stack).parent).lsn < GistPageGetNSN((*stack).page))
                    || GistPageIsDeleted((*stack).page) != 0
                {
                    /*
                     * The page was split or deleted while we momentarily
                     * unlocked the page. Go back to parent.
                     */
                    UnlockReleaseBuffer((*stack).buffer);
                    xlocked = false;
                    stack = (*stack).parent;
                    state.stack = stack;
                    continue;
                }
            }

            /* now state.stack->(page, buffer and blkno) points to leaf page */

            gistinserttuple(&raw mut state, stack, giststate, itup, InvalidOffsetNumber);
            LockBuffer((*stack).buffer, GIST_UNLOCK);

            /* Release any pins we might still hold before exiting */
            while !stack.is_null() {
                ReleaseBuffer((*stack).buffer);
                stack = (*stack).parent;
            }
            break;
        }
    }
}

/*
 * Traverse the tree to find path from root page to specified "child" block.
 *
 * returns a new insertion stack, starting from the parent of "child", up
 * to the root. *downlinkoffnum is set to the offset of the downlink in the
 * direct parent of child.
 *
 * To prevent deadlocks, this should lock only one page at a time.
 */
unsafe fn gistFindPath(
    r: Relation,
    child: BlockNumber,
    downlinkoffnum: *mut OffsetNumber,
) -> *mut GISTInsertStack {
    pg_func!(gistFindPath);
    let mut page: Page;
    let mut buffer: Buffer;
    let mut i: OffsetNumber;
    let mut maxoff: OffsetNumber;
    let mut iid: ItemId;
    let mut idxtuple: IndexTuple;
    let mut fifo: *mut List;
    let mut top: *mut GISTInsertStack;
    let mut ptr: *mut GISTInsertStack;
    let mut blkno: BlockNumber;

    top = palloc0_object::<GISTInsertStack>();
    (*top).blkno = GIST_ROOT_BLKNO as BlockNumber;
    (*top).downlinkoffnum = InvalidOffsetNumber;

    fifo = list_make1(top);
    while fifo != NIL {
        /* Get next page to visit */
        top = *linitial(fifo) as *mut GISTInsertStack;
        fifo = list_delete_first(fifo);

        buffer = ReadBuffer(r, (*top).blkno);
        LockBuffer(buffer, GIST_SHARE);
        gistcheckpage(r, buffer);
        page = BufferGetPage(buffer);

        if GistPageIsLeaf(page) != 0 {
            /*
             * Because we scan the index top-down, all the rest of the pages
             * in the queue must be leaf pages as well.
             */
            UnlockReleaseBuffer(buffer);
            break;
        }

        /* currently, internal pages are never deleted */
        Assert!(GistPageIsDeleted(page) == 0);

        (*top).lsn = BufferGetLSNAtomic(buffer);

        /*
         * If F_FOLLOW_RIGHT is set, the page to the right doesn't have a
         * downlink. This should not normally happen..
         */
        if GistFollowRight(page) != 0 {
            elog!(ERROR, "concurrent GiST page split was incomplete");
        }

        if !(*top).parent.is_null()
            && (*(*top).parent).lsn < GistPageGetNSN(page)
            && (*GistPageGetOpaque(page)).rightlink != InvalidBlockNumber
        /* sanity check */
        {
            /*
             * Page was split while we looked elsewhere. We didn't see the
             * downlink to the right page when we scanned the parent, so add
             * it to the queue now.
             *
             * Put the right page ahead of the queue, so that we visit it
             * next. That's important, because if this is the lowest internal
             * level, just above leaves, we might already have queued up some
             * leaf pages, and we assume that there can't be any non-leaf
             * pages behind leaf pages.
             */
            ptr = palloc0_object::<GISTInsertStack>();
            (*ptr).blkno = (*GistPageGetOpaque(page)).rightlink;
            (*ptr).downlinkoffnum = InvalidOffsetNumber;
            (*ptr).parent = (*top).parent;

            fifo = lcons(ptr.cast(), fifo);
        }

        maxoff = PageGetMaxOffsetNumber(page);

        i = FirstOffsetNumber;
        while i <= maxoff {
            iid = PageGetItemId(page, i);
            idxtuple = PageGetItem(page, iid) as IndexTuple;
            blkno = ItemPointerGetBlockNumber(&raw const (*idxtuple).t_tid);
            if blkno == child {
                /* Found it! */
                UnlockReleaseBuffer(buffer);
                *downlinkoffnum = i;
                return top;
            } else {
                /* Append this child to the list of pages to visit later */
                ptr = palloc0_object::<GISTInsertStack>();
                (*ptr).blkno = blkno;
                (*ptr).downlinkoffnum = i;
                (*ptr).parent = top;

                fifo = lappend(fifo, ptr.cast());
            }
            i = OffsetNumberNext(i);
        }

        UnlockReleaseBuffer(buffer);
    }

    elog!(
        ERROR,
        "failed to re-find parent of a page in index \"%s\", block %u",
        RelationGetRelationName(r),
        child
    );
    /* return NULL; keep compiler quiet */
}

/*
 * Updates the stack so that child->parent is the correct parent of the
 * child. child->parent must be exclusively locked on entry, and will
 * remain so at exit, but it might not be the same page anymore.
 */
unsafe fn gistFindCorrectParent(r: Relation, child: *mut GISTInsertStack, is_build: bool) {
    let mut parent: *mut GISTInsertStack = (*child).parent;
    let mut iid: ItemId;
    let mut idxtuple: IndexTuple;
    let mut maxoff: OffsetNumber;
    let mut ptr: *mut GISTInsertStack;

    gistcheckpage(r, (*parent).buffer);
    (*parent).page = BufferGetPage((*parent).buffer);
    maxoff = PageGetMaxOffsetNumber((*parent).page);

    /* Check if the downlink is still where it was before */
    if (*child).downlinkoffnum != InvalidOffsetNumber && (*child).downlinkoffnum <= maxoff {
        iid = PageGetItemId((*parent).page, (*child).downlinkoffnum);
        idxtuple = PageGetItem((*parent).page, iid) as IndexTuple;
        if ItemPointerGetBlockNumber(&raw const (*idxtuple).t_tid) == (*child).blkno {
            return; /* still there */
        }
    }

    /*
     * The page has changed since we looked. During normal operation, every
     * update of a page changes its LSN, so the LSN we memorized should have
     * changed too.
     *
     * During index build, however, we don't WAL-log the changes until we have
     * built the index, so the LSN doesn't change. There is no concurrent
     * activity during index build, but we might have changed the parent
     * ourselves.
     *
     * We will also get here if child->downlinkoffnum is invalid. That happens
     * if 'parent' had been updated by an earlier call to this function on its
     * grandchild, which had to move right.
     */
    Assert!(
        (*parent).lsn != PageGetLSN((*parent).page)
            || is_build
            || (*child).downlinkoffnum == InvalidOffsetNumber
    );

    /*
     * Scan the page to re-find the downlink. If the page was split, it might
     * have moved to a different page, so follow the right links until we find
     * it.
     */
    loop {
        let mut i: OffsetNumber;

        maxoff = PageGetMaxOffsetNumber((*parent).page);
        i = FirstOffsetNumber;
        while i <= maxoff {
            iid = PageGetItemId((*parent).page, i);
            idxtuple = PageGetItem((*parent).page, iid) as IndexTuple;
            if ItemPointerGetBlockNumber(&raw const (*idxtuple).t_tid) == (*child).blkno {
                /* yes!!, found */
                (*child).downlinkoffnum = i;
                return;
            }
            i = OffsetNumberNext(i);
        }

        (*parent).blkno = (*GistPageGetOpaque((*parent).page)).rightlink;
        (*parent).downlinkoffnum = InvalidOffsetNumber;
        UnlockReleaseBuffer((*parent).buffer);
        if (*parent).blkno == InvalidBlockNumber {
            /*
             * End of chain and still didn't find parent. It's a very-very
             * rare situation when the root was split.
             */
            break;
        }
        (*parent).buffer = ReadBuffer(r, (*parent).blkno);
        LockBuffer((*parent).buffer, GIST_EXCLUSIVE);
        gistcheckpage(r, (*parent).buffer);
        (*parent).page = BufferGetPage((*parent).buffer);
    }

    /*
     * awful!!, we need search tree to find parent ... , but before we should
     * release all old parent
     */

    ptr = (*(*child).parent).parent; /* child->parent already released above */
    while !ptr.is_null() {
        ReleaseBuffer((*ptr).buffer);
        ptr = (*ptr).parent;
    }

    /* ok, find new path */
    parent = gistFindPath(r, (*child).blkno, &raw mut (*child).downlinkoffnum);
    ptr = parent;

    /* read all buffers as expected by caller */
    /* note we don't lock them or gistcheckpage them here! */
    while !ptr.is_null() {
        (*ptr).buffer = ReadBuffer(r, (*ptr).blkno);
        (*ptr).page = BufferGetPage((*ptr).buffer);
        ptr = (*ptr).parent;
    }

    /* install new chain of parents to stack */
    (*child).parent = parent;

    /* make recursive call to normal processing */
    LockBuffer((*(*child).parent).buffer, GIST_EXCLUSIVE);
    gistFindCorrectParent(r, child, is_build);
}

/*
 * Form a downlink pointer for the page in 'buf'.
 */
unsafe fn gistformdownlink(
    rel: Relation,
    buf: Buffer,
    giststate: *mut GISTSTATE,
    stack: *mut GISTInsertStack,
    is_build: bool,
) -> IndexTuple {
    let page: Page = BufferGetPage(buf);
    let maxoff: OffsetNumber;
    let mut offset: OffsetNumber;
    let mut downlink: IndexTuple = null_mut();

    maxoff = PageGetMaxOffsetNumber(page);
    offset = FirstOffsetNumber;
    while offset <= maxoff {
        let ituple: IndexTuple = PageGetItem(page, PageGetItemId(page, offset)) as IndexTuple;

        if downlink.is_null() {
            downlink = CopyIndexTuple(ituple);
        } else {
            let newdownlink: IndexTuple;

            newdownlink = gistgetadjusted(rel, downlink, ituple, giststate);
            if !newdownlink.is_null() {
                downlink = newdownlink;
            }
        }
        offset = OffsetNumberNext(offset);
    }

    /*
     * If the page is completely empty, we can't form a meaningful downlink
     * for it. But we have to insert a downlink for the page. Any key will do,
     * as long as its consistent with the downlink of parent page, so that we
     * can legally insert it to the parent. A minimal one that matches as few
     * scans as possible would be best, to keep scans from doing useless work,
     * but we don't know how to construct that. So we just use the downlink of
     * the original page that was split - that's as far from optimal as it can
     * get but will do..
     */
    if downlink.is_null() {
        let iid: ItemId;

        LockBuffer((*(*stack).parent).buffer, GIST_EXCLUSIVE);
        gistFindCorrectParent(rel, stack, is_build);
        iid = PageGetItemId((*(*stack).parent).page, (*stack).downlinkoffnum);
        downlink = PageGetItem((*(*stack).parent).page, iid) as IndexTuple;
        downlink = CopyIndexTuple(downlink);
        LockBuffer((*(*stack).parent).buffer, GIST_UNLOCK);
    }

    ItemPointerSetBlockNumber(&raw mut (*downlink).t_tid, BufferGetBlockNumber(buf));
    GistTupleSetValid(downlink);

    downlink
}

/*
 * Complete the incomplete split of state->stack->page.
 */
unsafe fn gistfixsplit(state: *mut GISTInsertState, giststate: *mut GISTSTATE) {
    pg_func!(gistfixsplit);
    let stack: *mut GISTInsertStack = (*state).stack;
    let mut buf: Buffer;
    let mut page: Page;
    let mut splitinfo: *mut List = NIL;

    ereport!(
        LOG,
        errmsg!(
            "fixing incomplete split in index \"%s\", block %u",
            RelationGetRelationName((*state).r),
            (*stack).blkno
        )
    );

    Assert!(GistFollowRight((*stack).page) != 0);
    Assert!(OffsetNumberIsValid((*stack).downlinkoffnum));

    buf = (*stack).buffer;

    /*
     * Read the chain of split pages, following the rightlinks. Construct a
     * downlink tuple for each page.
     */
    loop {
        let si: *mut GISTPageSplitInfo = palloc_object::<GISTPageSplitInfo>();
        let downlink: IndexTuple;

        page = BufferGetPage(buf);

        /* Form the new downlink tuples to insert to parent */
        downlink = gistformdownlink((*state).r, buf, giststate, stack, (*state).is_build);

        (*si).buf = buf;
        (*si).downlink = downlink;

        splitinfo = lappend(splitinfo, si.cast());

        if GistFollowRight(page) != 0 {
            /* lock next page */
            buf = ReadBuffer((*state).r, (*GistPageGetOpaque(page)).rightlink);
            LockBuffer(buf, GIST_EXCLUSIVE);
        } else {
            break;
        }
    }

    /* Insert the downlinks */
    gistfinishsplit(state, stack, giststate, splitinfo, false);
}

/*
 * Insert or replace a tuple in stack->buffer. If 'oldoffnum' is valid, the
 * tuple at 'oldoffnum' is replaced, otherwise the tuple is inserted as new.
 * 'stack' represents the path from the root to the page being updated.
 *
 * The caller must hold an exclusive lock on stack->buffer.  The lock is still
 * held on return, but the page might not contain the inserted tuple if the
 * page was split. The function returns true if the page was split, false
 * otherwise.
 */
unsafe fn gistinserttuple(
    state: *mut GISTInsertState,
    stack: *mut GISTInsertStack,
    giststate: *mut GISTSTATE,
    mut tuple: IndexTuple,
    oldoffnum: OffsetNumber,
) -> bool {
    gistinserttuples(
        state,
        stack,
        giststate,
        &raw mut tuple,
        1,
        oldoffnum,
        InvalidBuffer,
        InvalidBuffer,
        false,
        false,
    )
}

/* ----------------
 * An extended workhorse version of gistinserttuple(). This version allows
 * inserting multiple tuples, or replacing a single tuple with multiple tuples.
 * This is used to recursively update the downlinks in the parent when a page
 * is split.
 *
 * If leftchild and rightchild are valid, we're inserting/replacing the
 * downlink for rightchild, and leftchild is its left sibling. We clear the
 * F_FOLLOW_RIGHT flag and update NSN on leftchild, atomically with the
 * insertion of the downlink.
 *
 * To avoid holding locks for longer than necessary, when recursing up the
 * tree to update the parents, the locking is a bit peculiar here. On entry,
 * the caller must hold an exclusive lock on stack->buffer, as well as
 * leftchild and rightchild if given. On return:
 *
 *	- Lock on stack->buffer is released, if 'unlockbuf' is true. The page is
 *	  always kept pinned, however.
 *	- Lock on 'leftchild' is released, if 'unlockleftchild' is true. The page
 *	  is kept pinned.
 *	- Lock and pin on 'rightchild' are always released.
 *
 * Returns 'true' if the page had to be split. Note that if the page was
 * split, the inserted/updated tuples might've been inserted to a right
 * sibling of stack->buffer instead of stack->buffer itself.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn gistinserttuples(
    state: *mut GISTInsertState,
    stack: *mut GISTInsertStack,
    giststate: *mut GISTSTATE,
    tuples: *mut IndexTuple,
    ntup: c_int,
    oldoffnum: OffsetNumber,
    leftchild: Buffer,
    rightchild: Buffer,
    unlockbuf: bool,
    unlockleftchild: bool,
) -> bool {
    let mut splitinfo: *mut List = NIL; /* uninitialized in the C; set by gistplacetopage */
    let is_split: bool;

    /*
     * Check for any rw conflicts (in serializable isolation level) just
     * before we intend to modify the page
     */
    CheckForSerializableConflictIn(
        (*state).r,
        null_mut(),
        BufferGetBlockNumber((*stack).buffer),
    );

    /* Insert the tuple(s) to the page, splitting the page if necessary */
    is_split = gistplacetopage(
        (*state).r,
        (*state).freespace,
        giststate,
        (*stack).buffer,
        tuples,
        ntup,
        oldoffnum,
        null_mut(),
        leftchild,
        &raw mut splitinfo,
        true,
        (*state).heapRel,
        (*state).is_build,
    );

    /*
     * Before recursing up in case the page was split, release locks on the
     * child pages. We don't need to keep them locked when updating the
     * parent.
     */
    if BufferIsValid(rightchild) {
        UnlockReleaseBuffer(rightchild);
    }
    if BufferIsValid(leftchild) && unlockleftchild {
        LockBuffer(leftchild, GIST_UNLOCK);
    }

    /*
     * If we had to split, insert/update the downlinks in the parent. If the
     * caller requested us to release the lock on stack->buffer, tell
     * gistfinishsplit() to do that as soon as it's safe to do so. If we
     * didn't have to split, release it ourselves.
     */
    if !splitinfo.is_null() {
        gistfinishsplit(state, stack, giststate, splitinfo, unlockbuf);
    } else if unlockbuf {
        LockBuffer((*stack).buffer, GIST_UNLOCK);
    }

    is_split
}

/*
 * Finish an incomplete split by inserting/updating the downlinks in parent
 * page. 'splitinfo' contains all the child pages involved in the split,
 * from left-to-right.
 *
 * On entry, the caller must hold a lock on stack->buffer and all the child
 * pages in 'splitinfo'. If 'unlockbuf' is true, the lock on stack->buffer is
 * released on return. The child pages are always unlocked and unpinned.
 */
unsafe fn gistfinishsplit(
    state: *mut GISTInsertState,
    stack: *mut GISTInsertStack,
    giststate: *mut GISTSTATE,
    splitinfo: *mut List,
    unlockbuf: bool,
) {
    let mut right: *mut GISTPageSplitInfo;
    let mut left: *mut GISTPageSplitInfo;
    let mut tuples: [IndexTuple; 2] = [null_mut(); 2]; /* uninitialized in the C */

    /* A split always contains at least two halves */
    Assert!(list_length(splitinfo) >= 2);

    /*
     * We need to insert downlinks for each new page, and update the downlink
     * for the original (leftmost) page in the split. Begin at the rightmost
     * page, inserting one downlink at a time until there's only two pages
     * left. Finally insert the downlink for the last new page and update the
     * downlink for the original page as one operation.
     */
    LockBuffer((*(*stack).parent).buffer, GIST_EXCLUSIVE);

    /*
     * Insert downlinks for the siblings from right to left, until there are
     * only two siblings left.
     */
    let mut pos: c_int = list_length(splitinfo) - 1;
    while pos > 1 {
        right = list_nth(splitinfo, pos) as *mut GISTPageSplitInfo;
        left = list_nth(splitinfo, pos - 1) as *mut GISTPageSplitInfo;

        gistFindCorrectParent((*state).r, stack, (*state).is_build);
        if gistinserttuples(
            state,
            (*stack).parent,
            giststate,
            &raw mut (*right).downlink,
            1,
            InvalidOffsetNumber,
            (*left).buf,
            (*right).buf,
            false,
            false,
        ) {
            /*
             * If the parent page was split, the existing downlink might have
             * moved.
             */
            (*stack).downlinkoffnum = InvalidOffsetNumber;
        }
        /* gistinserttuples() released the lock on right->buf. */
        pos -= 1;
    }

    right = *lsecond(splitinfo) as *mut GISTPageSplitInfo;
    left = *linitial(splitinfo) as *mut GISTPageSplitInfo;

    /*
     * Finally insert downlink for the remaining right page and update the
     * downlink for the original page to not contain the tuples that were
     * moved to the new pages.
     */
    tuples[0] = (*left).downlink;
    tuples[1] = (*right).downlink;
    gistFindCorrectParent((*state).r, stack, (*state).is_build);
    let _ = gistinserttuples(
        state,
        (*stack).parent,
        giststate,
        tuples.as_mut_ptr(),
        2,
        (*stack).downlinkoffnum,
        (*left).buf,
        (*right).buf,
        true,      /* Unlock parent */
        unlockbuf, /* Unlock stack->buffer if caller wants that */
    );

    /*
     * The downlink might have moved when we updated it. Even if the page
     * wasn't split, because gistinserttuples() implements updating the old
     * tuple by removing and re-inserting it!
     */
    (*stack).downlinkoffnum = InvalidOffsetNumber;

    Assert!((*left).buf == (*stack).buffer);

    /*
     * If we split the page because we had to adjust the downlink on an
     * internal page, while descending the tree for inserting a new tuple,
     * then this might no longer be the correct page for the new tuple. The
     * downlink to this page might not cover the new tuple anymore, it might
     * need to go to the newly-created right sibling instead. Tell the caller
     * to walk back up the stack, to re-check at the parent which page to
     * insert to.
     *
     * Normally, the LSN-NSN interlock during the tree descend would also
     * detect that a concurrent split happened (by ourselves), and cause us to
     * retry at the parent. But that mechanism doesn't work during index
     * build, because we don't do WAL-logging, and don't update LSNs, during
     * index build.
     */
    (*stack).retry_from_parent = true;
}

/*
 * gistSplit -- split a page in the tree and fill struct
 * used for XLOG and real writes buffers. Function is recursive, ie
 * it will split page until keys will fit in every page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistSplit(
    r: Relation,
    page: Page,
    itup: *mut IndexTuple, /* contains compressed entry */
    len: c_int,
    giststate: *mut GISTSTATE,
) -> *mut SplitPageLayout {
    pg_func!(gistSplit);
    let lvectup: *mut IndexTuple;
    let rvectup: *mut IndexTuple;
    let mut v: GistSplitVector = zeroed(); /* uninitialized in the C */
    let mut i: c_int;
    let mut res: *mut SplitPageLayout = null_mut();

    /* this should never recurse very deeply, but better safe than sorry */
    check_stack_depth();

    /* there's no point in splitting an empty page */
    Assert!(len > 0);

    /*
     * If a single tuple doesn't fit on a page, no amount of splitting will
     * help.
     */
    if len == 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "index row size %zu exceeds maximum %zu for index \"%s\"",
                IndexTupleSize(*itup),
                GiSTPageSize,
                RelationGetRelationName(r)
            )
        );
    }

    memset(
        (&raw mut v.spl_lisnull).cast(),
        true as c_int,
        size_of::<bool>().wrapping_mul((*(*giststate).nonLeafTupdesc).natts as usize),
    );
    memset(
        (&raw mut v.spl_risnull).cast(),
        true as c_int,
        size_of::<bool>().wrapping_mul((*(*giststate).nonLeafTupdesc).natts as usize),
    );
    gistSplitByKey(r, page, itup, len, giststate, &raw mut v, 0);

    /* form left and right vector */
    lvectup = palloc_array::<IndexTuple>((len + 1) as Size);
    rvectup = palloc_array::<IndexTuple>((len + 1) as Size);

    i = 0;
    while i < v.splitVector.spl_nleft {
        *lvectup.offset(i as isize) =
            *itup.offset((*v.splitVector.spl_left.offset(i as isize) as c_int - 1) as isize);
        i += 1;
    }

    i = 0;
    while i < v.splitVector.spl_nright {
        *rvectup.offset(i as isize) =
            *itup.offset((*v.splitVector.spl_right.offset(i as isize) as c_int - 1) as isize);
        i += 1;
    }

    /* finalize splitting (may need another split) */
    if !gistfitpage(rvectup, v.splitVector.spl_nright) {
        res = gistSplit(r, page, rvectup, v.splitVector.spl_nright, giststate);
    } else {
        ROTATEDIST(&raw mut res);
        (*res).block.num = v.splitVector.spl_nright;
        (*res).list = gistfillitupvec(rvectup, v.splitVector.spl_nright, &raw mut (*res).lenlist);
        (*res).itup = gistFormTuple(
            giststate,
            r,
            (&raw mut v.spl_rattr).cast::<Datum>(),
            (&raw mut v.spl_risnull).cast::<bool>(),
            false,
        );
    }

    if !gistfitpage(lvectup, v.splitVector.spl_nleft) {
        let mut resptr: *mut SplitPageLayout;
        let subres: *mut SplitPageLayout;

        subres = gistSplit(r, page, lvectup, v.splitVector.spl_nleft, giststate);
        resptr = subres;

        /* install on list's tail */
        while !(*resptr).next.is_null() {
            resptr = (*resptr).next;
        }

        (*resptr).next = res;
        res = subres;
    } else {
        ROTATEDIST(&raw mut res);
        (*res).block.num = v.splitVector.spl_nleft;
        (*res).list = gistfillitupvec(lvectup, v.splitVector.spl_nleft, &raw mut (*res).lenlist);
        (*res).itup = gistFormTuple(
            giststate,
            r,
            (&raw mut v.spl_lattr).cast::<Datum>(),
            (&raw mut v.spl_lisnull).cast::<bool>(),
            false,
        );
    }

    res
}

/*
 * Create a GISTSTATE and fill it with information about the index
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initGISTstate(index: Relation) -> *mut GISTSTATE {
    pg_func!(initGISTstate);
    let giststate: *mut GISTSTATE;
    let scanCxt: MemoryContext;
    let oldCxt: MemoryContext;
    let mut i: c_int;

    /* safety check to protect fixed-size arrays in GISTSTATE */
    if (*(*index).rd_att).natts > INDEX_MAX_KEYS as c_int {
        elog!(
            ERROR,
            "numberOfAttributes %d > %d",
            (*(*index).rd_att).natts,
            INDEX_MAX_KEYS as c_int
        );
    }

    /* Create the memory context that will hold the GISTSTATE */
    scanCxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"GiST scan context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldCxt = MemoryContextSwitchTo(scanCxt);

    /* Create and fill in the GISTSTATE */
    giststate = palloc_object::<GISTSTATE>();

    (*giststate).scanCxt = scanCxt;
    (*giststate).tempCxt = scanCxt; /* caller must change this if needed */
    (*giststate).leafTupdesc = (*index).rd_att;

    /*
     * The truncated tupdesc for non-leaf index tuples, which doesn't contain
     * the INCLUDE attributes.
     *
     * It is used to form tuples during tuple adjustment and page split.
     * B-tree creates shortened tuple descriptor for every truncated tuple,
     * because it is doing this less often: it does not have to form truncated
     * tuples during page split.  Also, B-tree is not adjusting tuples on
     * internal pages the way GiST does.
     */
    (*giststate).nonLeafTupdesc = CreateTupleDescTruncatedCopy(
        (*index).rd_att,
        IndexRelationGetNumberOfKeyAttributes(index) as c_int,
    );

    i = 0;
    while i < IndexRelationGetNumberOfKeyAttributes(index) as c_int {
        fmgr_info_copy(
            elem(&raw mut (*giststate).consistentFn, i),
            index_getprocinfo(index, (i + 1) as AttrNumber, GIST_CONSISTENT_PROC as uint16),
            scanCxt,
        );
        fmgr_info_copy(
            elem(&raw mut (*giststate).unionFn, i),
            index_getprocinfo(index, (i + 1) as AttrNumber, GIST_UNION_PROC as uint16),
            scanCxt,
        );

        /* opclasses are not required to provide a Compress method */
        if OidIsValid(index_getprocid(
            index,
            (i + 1) as AttrNumber,
            GIST_COMPRESS_PROC as uint16,
        )) {
            fmgr_info_copy(
                elem(&raw mut (*giststate).compressFn, i),
                index_getprocinfo(index, (i + 1) as AttrNumber, GIST_COMPRESS_PROC as uint16),
                scanCxt,
            );
        } else {
            (*elem(&raw mut (*giststate).compressFn, i)).fn_oid = InvalidOid;
        }

        /* opclasses are not required to provide a Decompress method */
        if OidIsValid(index_getprocid(
            index,
            (i + 1) as AttrNumber,
            GIST_DECOMPRESS_PROC as uint16,
        )) {
            fmgr_info_copy(
                elem(&raw mut (*giststate).decompressFn, i),
                index_getprocinfo(index, (i + 1) as AttrNumber, GIST_DECOMPRESS_PROC as uint16),
                scanCxt,
            );
        } else {
            (*elem(&raw mut (*giststate).decompressFn, i)).fn_oid = InvalidOid;
        }

        fmgr_info_copy(
            elem(&raw mut (*giststate).penaltyFn, i),
            index_getprocinfo(index, (i + 1) as AttrNumber, GIST_PENALTY_PROC as uint16),
            scanCxt,
        );
        fmgr_info_copy(
            elem(&raw mut (*giststate).picksplitFn, i),
            index_getprocinfo(index, (i + 1) as AttrNumber, GIST_PICKSPLIT_PROC as uint16),
            scanCxt,
        );
        fmgr_info_copy(
            elem(&raw mut (*giststate).equalFn, i),
            index_getprocinfo(index, (i + 1) as AttrNumber, GIST_EQUAL_PROC as uint16),
            scanCxt,
        );

        /* opclasses are not required to provide a Distance method */
        if OidIsValid(index_getprocid(
            index,
            (i + 1) as AttrNumber,
            GIST_DISTANCE_PROC as uint16,
        )) {
            fmgr_info_copy(
                elem(&raw mut (*giststate).distanceFn, i),
                index_getprocinfo(index, (i + 1) as AttrNumber, GIST_DISTANCE_PROC as uint16),
                scanCxt,
            );
        } else {
            (*elem(&raw mut (*giststate).distanceFn, i)).fn_oid = InvalidOid;
        }

        /* opclasses are not required to provide a Fetch method */
        if OidIsValid(index_getprocid(
            index,
            (i + 1) as AttrNumber,
            GIST_FETCH_PROC as uint16,
        )) {
            fmgr_info_copy(
                elem(&raw mut (*giststate).fetchFn, i),
                index_getprocinfo(index, (i + 1) as AttrNumber, GIST_FETCH_PROC as uint16),
                scanCxt,
            );
        } else {
            (*elem(&raw mut (*giststate).fetchFn, i)).fn_oid = InvalidOid;
        }

        /*
         * If the index column has a specified collation, we should honor that
         * while doing comparisons.  However, we may have a collatable storage
         * type for a noncollatable indexed data type.  If there's no index
         * collation then specify default collation in case the support
         * functions need collation.  This is harmless if the support
         * functions don't care about collation, so we just do it
         * unconditionally.  (We could alternatively call get_typcollation,
         * but that seems like expensive overkill --- there aren't going to be
         * any cases where a GiST storage type has a nondefault collation.)
         */
        if OidIsValid(*(*index).rd_indcollation.offset(i as isize)) {
            *elem(&raw mut (*giststate).supportCollation, i) =
                *(*index).rd_indcollation.offset(i as isize);
        } else {
            *elem(&raw mut (*giststate).supportCollation, i) = DEFAULT_COLLATION_OID as Oid;
        }
        i += 1;
    }

    /* No opclass information for INCLUDE attributes */
    while i < (*(*index).rd_att).natts {
        (*elem(&raw mut (*giststate).consistentFn, i)).fn_oid = InvalidOid;
        (*elem(&raw mut (*giststate).unionFn, i)).fn_oid = InvalidOid;
        (*elem(&raw mut (*giststate).compressFn, i)).fn_oid = InvalidOid;
        (*elem(&raw mut (*giststate).decompressFn, i)).fn_oid = InvalidOid;
        (*elem(&raw mut (*giststate).penaltyFn, i)).fn_oid = InvalidOid;
        (*elem(&raw mut (*giststate).picksplitFn, i)).fn_oid = InvalidOid;
        (*elem(&raw mut (*giststate).equalFn, i)).fn_oid = InvalidOid;
        (*elem(&raw mut (*giststate).distanceFn, i)).fn_oid = InvalidOid;
        (*elem(&raw mut (*giststate).fetchFn, i)).fn_oid = InvalidOid;
        *elem(&raw mut (*giststate).supportCollation, i) = InvalidOid;
        i += 1;
    }

    MemoryContextSwitchTo(oldCxt);

    giststate
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn freeGISTstate(giststate: *mut GISTSTATE) {
    /* It's sufficient to delete the scanCxt */
    MemoryContextDelete((*giststate).scanCxt);
}

/*
 * gistprunepage() -- try to remove LP_DEAD items from the given page.
 * Function assumes that buffer is exclusively locked.
 */
unsafe fn gistprunepage(rel: Relation, page: Page, buffer: Buffer, heapRel: Relation) {
    let mut deletable: [OffsetNumber; MaxIndexTuplesPerPage as usize] =
        [0; MaxIndexTuplesPerPage as usize]; /* uninitialized in the C */
    let mut ndeletable: c_int = 0;
    let mut offnum: OffsetNumber;
    let maxoff: OffsetNumber;

    Assert!(GistPageIsLeaf(page) != 0);

    /*
     * Scan over all items to see which ones need to be deleted according to
     * LP_DEAD flags.
     */
    maxoff = PageGetMaxOffsetNumber(page);
    offnum = FirstOffsetNumber;
    while offnum <= maxoff {
        let itemId: ItemId = PageGetItemId(page, offnum);

        if ItemIdIsDead(itemId) {
            *deletable.as_mut_ptr().offset(ndeletable as isize) = offnum;
            ndeletable += 1;
        }
        offnum = OffsetNumberNext(offnum);
    }

    if ndeletable > 0 {
        let mut snapshotConflictHorizon: TransactionId = InvalidTransactionId;

        if XLogStandbyInfoActive() && RelationNeedsWAL(rel) {
            snapshotConflictHorizon = index_compute_xid_horizon_for_tuples(
                rel,
                heapRel,
                buffer,
                deletable.as_mut_ptr(),
                ndeletable,
            );
        }

        START_CRIT_SECTION();

        PageIndexMultiDelete(page, deletable.as_mut_ptr(), ndeletable);

        /*
         * Mark the page as not containing any LP_DEAD items.  This is not
         * certainly true (there might be some that have recently been marked,
         * but weren't included in our target-item list), but it will almost
         * always be true and it doesn't seem worth an additional page scan to
         * check it. Remember that F_HAS_GARBAGE is only a hint anyway.
         */
        GistClearPageHasGarbage(page);

        MarkBufferDirty(buffer);

        /* XLOG stuff */
        if RelationNeedsWAL(rel) {
            let recptr: XLogRecPtr;

            recptr = gistXLogDelete(
                buffer,
                deletable.as_mut_ptr(),
                ndeletable,
                snapshotConflictHorizon,
                heapRel,
            );

            PageSetLSN(page, recptr);
        } else {
            PageSetLSN(page, XLogGetFakeLSN(rel));
        }

        END_CRIT_SECTION();
    }

    /*
     * Note: if we didn't find any LP_DEAD items, then the page's
     * F_HAS_GARBAGE hint bit is falsely set.  We do not bother expending a
     * separate write to clear it, however.  We will clear it when we split
     * the page.
     */
}
