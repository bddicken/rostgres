/*-------------------------------------------------------------------------
 *
 * system.rs
 *	  support routines for SYSTEM tablesample method
 *
 * To ensure repeatability of samples, it is necessary that selection of a
 * given tuple be history-independent; otherwise syncscanning would break
 * repeatability, to say nothing of logically-irrelevant maintenance such
 * as physical extension or shortening of the relation.
 *
 * To achieve that, we proceed by hashing each candidate block number together
 * with the active seed, and then selecting it if the hash is less than the
 * cutoff value computed from the selection probability by BeginSampleScan.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/tablesample/system.rs
 *
 * Ported from system.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uchar, c_void};
use core::mem::{offset_of, size_of};

use pg_sys::cconv::double_to_uint32_as_c;
use pg_sys::libc::{isnan, rint};
use pg_sys::*;

pg_check_decl!(tsm_system_handler(_));

/* Private state */
#[repr(C)]
struct SystemSamplerData {
    cutoff: uint64,         /* select blocks with hash less than this */
    seed: uint32,           /* random seed */
    nextblock: BlockNumber, /* next block to consider sampling */
    lt: OffsetNumber,       /* last tuple returned from current block */
}

const _: () = assert!(size_of::<SystemSamplerData>() == 24);
const _: () = assert!(offset_of!(SystemSamplerData, cutoff) == 0);
const _: () = assert!(offset_of!(SystemSamplerData, seed) == 8);
const _: () = assert!(offset_of!(SystemSamplerData, nextblock) == 12);
const _: () = assert!(offset_of!(SystemSamplerData, lt) == 16);

/*
 * Create a TsmRoutine descriptor for the SYSTEM method.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn tsm_system_handler(fcinfo: FunctionCallInfo) -> Datum {
    let tsm: *mut TsmRoutine = makeNode::<TsmRoutine>(T_TsmRoutine);

    (*tsm).parameterTypes = list_make1_oid(FLOAT4OID as Oid);
    (*tsm).repeatable_across_queries = true;
    (*tsm).repeatable_across_scans = true;
    (*tsm).SampleScanGetSampleSize = Some(system_samplescangetsamplesize);
    (*tsm).InitSampleScan = Some(system_initsamplescan);
    (*tsm).BeginSampleScan = Some(system_beginsamplescan);
    (*tsm).NextSampleBlock = Some(system_nextsampleblock);
    (*tsm).NextSampleTuple = Some(system_nextsampletuple);
    (*tsm).EndSampleScan = None;

    PointerGetDatum(tsm)
}

/*
 * Sample size estimation.
 */
#[allow(unused_variables)]
unsafe extern "C" fn system_samplescangetsamplesize(
    root: *mut PlannerInfo,
    baserel: *mut RelOptInfo,
    paramexprs: *mut List,
    pages: *mut BlockNumber,
    tuples: *mut f64,
) {
    let mut pctnode: *mut Node;
    let mut samplefract: float4;

    /* Try to extract an estimate for the sample percentage */
    pctnode = *linitial(paramexprs) as *mut Node;
    pctnode = estimate_expression_value(root, pctnode);

    if IsA(pctnode, T_Const) && !(*(pctnode as *mut Const)).constisnull {
        samplefract = DatumGetFloat4((*(pctnode as *mut Const)).constvalue);
        if samplefract >= 0.0 && samplefract <= 100.0 && isnan(samplefract as f64) == 0 {
            samplefract /= 100.0f32;
        } else {
            /* Default samplefract if the value is bogus */
            samplefract = 0.1f32;
        }
    } else {
        /* Default samplefract if we didn't obtain a non-null Const */
        samplefract = 0.1f32;
    }

    /* We'll visit a sample of the pages ... */
    /*
     * BlockNumber * float4 is computed in float; the double result of
     * clamp_row_est() is converted back to BlockNumber.  samplefract is at
     * most 1, so the value is below 2^32 except when float rounding takes a
     * page count above 4294967167 up to 2^32: out of range in C, where the
     * compiled code gives 0 on x86-64 and UINT32_MAX on arm64, which is
     * what double_to_uint32_as_c() gives.
     */
    *pages = double_to_uint32_as_c(clamp_row_est(
        ((*baserel).pages as float4 * samplefract) as f64,
    ));

    /* ... and hopefully get a representative number of tuples from them */
    *tuples = clamp_row_est((*baserel).tuples * samplefract as f64);
}

/*
 * Initialize during executor setup.
 */
#[allow(unused_variables)]
unsafe extern "C" fn system_initsamplescan(node: *mut SampleScanState, eflags: c_int) {
    (*node).tsm_state = palloc0_object::<SystemSamplerData>() as *mut c_void;
}

/*
 * Examine parameters and prepare for a sample scan.
 */
#[allow(unused_variables)]
unsafe extern "C" fn system_beginsamplescan(
    node: *mut SampleScanState,
    params: *mut Datum,
    nparams: c_int,
    seed: uint32,
) {
    pg_func!(system_beginsamplescan);
    let sampler: *mut SystemSamplerData = (*node).tsm_state as *mut SystemSamplerData;
    let percent: f64 = DatumGetFloat4(*params.offset(0)) as f64;
    let dcutoff: f64;

    if percent < 0.0 || percent > 100.0 || isnan(percent) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLESAMPLE_ARGUMENT),
            errmsg!("sample percentage must be between 0 and 100")
        );
    }

    /*
     * The cutoff is sample probability times (PG_UINT32_MAX + 1); we have to
     * store that as a uint64, of course.  Note that this gives strictly
     * correct behavior at the limits of zero or one probability.
     */
    dcutoff = rint((PG_UINT32_MAX as f64 + 1.0) * percent / 100.0);
    /* in range: percent is between 0 and 100, so dcutoff is in [0, 2^32] */
    (*sampler).cutoff = dcutoff as uint64;
    (*sampler).seed = seed;
    (*sampler).nextblock = 0;
    (*sampler).lt = InvalidOffsetNumber;

    /*
     * Bulkread buffer access strategy probably makes sense unless we're
     * scanning a very small fraction of the table.  The 1% cutoff here is a
     * guess.  We should use pagemode visibility checking, since we scan all
     * tuples on each selected page.
     */
    (*node).use_bulkread = percent >= 1.0;
    (*node).use_pagemode = true;
}

/*
 * Select next block to sample.
 */
unsafe extern "C" fn system_nextsampleblock(
    node: *mut SampleScanState,
    nblocks: BlockNumber,
) -> BlockNumber {
    let sampler: *mut SystemSamplerData = (*node).tsm_state as *mut SystemSamplerData;
    let mut nextblock: BlockNumber = (*sampler).nextblock;
    let mut hashinput: [uint32; 2] = [0; 2]; /* uninitialized in the C */

    /*
     * We compute the hash by applying hash_any to an array of 2 uint32's
     * containing the block number and seed.  This is efficient to set up, and
     * with the current implementation of hash_any, it gives
     * machine-independent results, which is a nice property for regression
     * testing.
     *
     * These words in the hash input are the same throughout the block:
     */
    hashinput[1] = (*sampler).seed;

    /*
     * Loop over block numbers until finding suitable block or reaching end of
     * relation.
     */
    while nextblock < nblocks {
        let hash: uint32;

        hashinput[0] = nextblock;

        hash = DatumGetUInt32(hash_any(
            hashinput.as_ptr() as *const c_uchar,
            size_of::<[uint32; 2]>() as c_int,
        ));
        if (hash as uint64) < (*sampler).cutoff {
            break;
        }
        /* nextblock < nblocks, so this cannot wrap */
        nextblock += 1;
    }

    if nextblock < nblocks {
        /* Found a suitable block; remember where we should start next time */
        /* nextblock < nblocks, so this cannot wrap */
        (*sampler).nextblock = nextblock + 1;
        return nextblock;
    }

    /* Done, but let's reset nextblock to 0 for safety. */
    (*sampler).nextblock = 0;
    InvalidBlockNumber
}

/*
 * Select next sampled tuple in current block.
 *
 * In block sampling, we just want to sample all the tuples in each selected
 * block.
 *
 * It is OK here to return an offset without knowing if the tuple is visible
 * (or even exists); nodeSamplescan.c will deal with that.
 *
 * When we reach end of the block, return InvalidOffsetNumber which tells
 * SampleScan to go to next block.
 */
#[allow(unused_variables)]
unsafe extern "C" fn system_nextsampletuple(
    node: *mut SampleScanState,
    blockno: BlockNumber,
    maxoffset: OffsetNumber,
) -> OffsetNumber {
    let sampler: *mut SystemSamplerData = (*node).tsm_state as *mut SystemSamplerData;
    let mut tupoffset: OffsetNumber = (*sampler).lt;

    /* Advance to next possible offset on page */
    if tupoffset == InvalidOffsetNumber {
        tupoffset = FirstOffsetNumber;
    } else {
        tupoffset = tupoffset.wrapping_add(1);
    }

    /* Done? */
    if tupoffset > maxoffset {
        tupoffset = InvalidOffsetNumber;
    }

    (*sampler).lt = tupoffset;

    tupoffset
}
