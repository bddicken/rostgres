/*-------------------------------------------------------------------------
 *
 * bernoulli.rs
 *	  support routines for BERNOULLI tablesample method
 *
 * To ensure repeatability of samples, it is necessary that selection of a
 * given tuple be history-independent; otherwise syncscanning would break
 * repeatability, to say nothing of logically-irrelevant maintenance such
 * as physical extension or shortening of the relation.
 *
 * To achieve that, we proceed by hashing each candidate TID together with
 * the active seed, and then selecting it if the hash is less than the
 * cutoff value computed from the selection probability by BeginSampleScan.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/tablesample/bernoulli.rs
 *
 * Ported from bernoulli.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_uchar};
use core::mem::{offset_of, size_of};

use pg_sys::libc::{isnan, rint};
use pg_sys::*;

pg_check_decl!(tsm_bernoulli_handler(_));

/* Private state */
#[repr(C)]
struct BernoulliSamplerData {
    cutoff: uint64,   /* select tuples with hash less than this */
    seed: uint32,     /* random seed */
    lt: OffsetNumber, /* last tuple returned from current block */
}

const _: () = assert!(size_of::<BernoulliSamplerData>() == 16);
const _: () = assert!(offset_of!(BernoulliSamplerData, cutoff) == 0);
const _: () = assert!(offset_of!(BernoulliSamplerData, seed) == 8);
const _: () = assert!(offset_of!(BernoulliSamplerData, lt) == 12);

/*
 * Create a TsmRoutine descriptor for the BERNOULLI method.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn tsm_bernoulli_handler(fcinfo: FunctionCallInfo) -> Datum {
    let tsm: *mut TsmRoutine = makeNode::<TsmRoutine>(T_TsmRoutine);

    (*tsm).parameterTypes = list_make1_oid(FLOAT4OID as Oid);
    (*tsm).repeatable_across_queries = true;
    (*tsm).repeatable_across_scans = true;
    (*tsm).SampleScanGetSampleSize = Some(bernoulli_samplescangetsamplesize);
    (*tsm).InitSampleScan = Some(bernoulli_initsamplescan);
    (*tsm).BeginSampleScan = Some(bernoulli_beginsamplescan);
    (*tsm).NextSampleBlock = None;
    (*tsm).NextSampleTuple = Some(bernoulli_nextsampletuple);
    (*tsm).EndSampleScan = None;

    PointerGetDatum(tsm)
}

/*
 * Sample size estimation.
 */
#[allow(unused_variables)]
unsafe extern "C" fn bernoulli_samplescangetsamplesize(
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

    /* We'll visit all pages of the baserel */
    *pages = (*baserel).pages;
    *tuples = clamp_row_est((*baserel).tuples * samplefract as f64);
}

/*
 * Initialize during executor setup.
 */
#[allow(unused_variables)]
unsafe extern "C" fn bernoulli_initsamplescan(node: *mut SampleScanState, eflags: c_int) {
    (*node).tsm_state = palloc0(size_of::<BernoulliSamplerData>());
}

/*
 * Examine parameters and prepare for a sample scan.
 */
#[allow(unused_variables)]
unsafe extern "C" fn bernoulli_beginsamplescan(
    node: *mut SampleScanState,
    params: *mut Datum,
    nparams: c_int,
    seed: uint32,
) {
    pg_func!(bernoulli_beginsamplescan);
    let sampler: *mut BernoulliSamplerData = (*node).tsm_state as *mut BernoulliSamplerData;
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
    (*sampler).lt = InvalidOffsetNumber;

    /*
     * Use bulkread, since we're scanning all pages.  But pagemode visibility
     * checking is a win only at larger sampling fractions.  The 25% cutoff
     * here is based on very limited experimentation.
     */
    (*node).use_bulkread = true;
    (*node).use_pagemode = percent >= 25.0;
}

/*
 * Select next sampled tuple in current block.
 *
 * It is OK here to return an offset without knowing if the tuple is visible
 * (or even exists).  The reason is that we do the coinflip for every tuple
 * offset in the table.  Since all tuples have the same probability of being
 * returned, it doesn't matter if we do extra coinflips for invisible tuples.
 *
 * When we reach end of the block, return InvalidOffsetNumber which tells
 * SampleScan to go to next block.
 */
unsafe extern "C" fn bernoulli_nextsampletuple(
    node: *mut SampleScanState,
    blockno: BlockNumber,
    maxoffset: OffsetNumber,
) -> OffsetNumber {
    let sampler: *mut BernoulliSamplerData = (*node).tsm_state as *mut BernoulliSamplerData;
    let mut tupoffset: OffsetNumber = (*sampler).lt;
    let mut hashinput: [uint32; 3] = [0; 3]; /* uninitialized in the C */

    /* Advance to first/next tuple in block */
    if tupoffset == InvalidOffsetNumber {
        tupoffset = FirstOffsetNumber;
    } else {
        tupoffset = tupoffset.wrapping_add(1);
    }

    /*
     * We compute the hash by applying hash_any to an array of 3 uint32's
     * containing the block, offset, and seed.  This is efficient to set up,
     * and with the current implementation of hash_any, it gives
     * machine-independent results, which is a nice property for regression
     * testing.
     *
     * These words in the hash input are the same throughout the block:
     */
    hashinput[0] = blockno;
    hashinput[2] = (*sampler).seed;

    /*
     * Loop over tuple offsets until finding suitable TID or reaching end of
     * block.
     */
    while tupoffset <= maxoffset {
        let hash: uint32;

        hashinput[1] = tupoffset as uint32;

        hash = DatumGetUInt32(hash_any(
            hashinput.as_ptr() as *const c_uchar,
            size_of::<[uint32; 3]>() as c_int,
        ));
        if (hash as uint64) < (*sampler).cutoff {
            break;
        }
        tupoffset = tupoffset.wrapping_add(1);
    }

    if tupoffset > maxoffset {
        tupoffset = InvalidOffsetNumber;
    }

    (*sampler).lt = tupoffset;

    tupoffset
}
