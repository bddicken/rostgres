/*-------------------------------------------------------------------------
 *
 * indexfsm.rs
 *	  POSTGRES free space map for quickly finding free pages in relations
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/freespace/indexfsm.rs
 *
 *
 * NOTES:
 *
 *	This is similar to the FSM used for heap, in freespace.c, but instead
 *	of tracking the amount of free space on pages, we only track whether
 *	pages are completely free or in-use. We use the same FSM implementation
 *	as for heaps, using 0 to denote used pages, and (BLCKSZ - 1) for unused.
 *
 * Ported from indexfsm.c.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::*;

pg_check_decl!(GetFreeIndexPage(_));
pg_check_decl!(RecordFreeIndexPage(_, _));
pg_check_decl!(RecordUsedIndexPage(_, _));
pg_check_decl!(IndexFreeSpaceMapVacuum(_));

/*
 * Exported routines
 */

/*
 * GetFreeIndexPage - return a free page from the FSM
 *
 * As a side effect, the page is marked as used in the FSM.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetFreeIndexPage(rel: Relation) -> BlockNumber {
    /* BLCKSZ / 2 is an int, converted to Size */
    let blkno: BlockNumber = GetPageWithFreeSpace(rel, (BLCKSZ / 2) as Size);

    if blkno != InvalidBlockNumber {
        RecordUsedIndexPage(rel, blkno);
    }

    blkno
}

/*
 * RecordFreeIndexPage - mark a page as free in the FSM
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RecordFreeIndexPage(rel: Relation, freeBlock: BlockNumber) {
    /* BLCKSZ - 1 is an int, converted to Size */
    RecordPageWithFreeSpace(rel, freeBlock, (BLCKSZ - 1) as Size);
}

/*
 * RecordUsedIndexPage - mark a page as used in the FSM
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RecordUsedIndexPage(rel: Relation, usedBlock: BlockNumber) {
    RecordPageWithFreeSpace(rel, usedBlock, 0);
}

/*
 * IndexFreeSpaceMapVacuum - scan and fix any inconsistencies in the FSM
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IndexFreeSpaceMapVacuum(rel: Relation) {
    FreeSpaceMapVacuum(rel);
}
