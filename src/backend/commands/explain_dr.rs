/*-------------------------------------------------------------------------
 *
 * explain_dr.rs
 *	  Explain DestReceiver to measure serialization overhead
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994-5, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/commands/explain_dr.rs
 *
 * Ported from explain_dr.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memset, strlen};
use pg_sys::*;

pg_check_decl!(CreateExplainSerializeDestReceiver(_));
pg_check_decl!(GetSerializationMetrics(_));

/*
 * DestReceiver functions for SERIALIZE option
 *
 * A DestReceiver for query tuples, that serializes passed rows into RowData
 * messages while measuring the resources expended and total serialized size,
 * while never sending the data to the client.  This allows measuring the
 * overhead of deTOASTing and datatype out/sendfuncs, which are not otherwise
 * exercisable without actually hitting the network.
 */
#[repr(C)]
struct SerializeDestReceiver {
    pub_: DestReceiver,
    es: *mut ExplainState,     /* this EXPLAIN statement's ExplainState */
    format: int8,              /* text or binary, like pq wire protocol */
    attrinfo: TupleDesc,       /* the output tuple desc */
    nattrs: c_int,             /* current number of columns */
    finfos: *mut FmgrInfo,     /* precomputed call info for output fns */
    tmpcontext: MemoryContext, /* per-row temporary memory context */
    buf: StringInfoData,       /* buffer to hold the constructed message */
    metrics: SerializeMetrics, /* collected metrics */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<SerializeDestReceiver>() == 256);
const _: () = assert!(offset_of!(SerializeDestReceiver, pub_) == 0);
const _: () = assert!(offset_of!(SerializeDestReceiver, es) == 40);
const _: () = assert!(offset_of!(SerializeDestReceiver, format) == 48);
const _: () = assert!(offset_of!(SerializeDestReceiver, attrinfo) == 56);
const _: () = assert!(offset_of!(SerializeDestReceiver, nattrs) == 64);
const _: () = assert!(offset_of!(SerializeDestReceiver, finfos) == 72);
const _: () = assert!(offset_of!(SerializeDestReceiver, tmpcontext) == 80);
const _: () = assert!(offset_of!(SerializeDestReceiver, buf) == 88);
const _: () = assert!(offset_of!(SerializeDestReceiver, metrics) == 112);

/*
 * Get the function lookup info that we'll need for output.
 *
 * This is a subset of what printtup_prepare_info() does.  We don't need to
 * cope with format choices varying across columns, so it's slightly simpler.
 */
unsafe fn serialize_prepare_info(
    receiver: *mut SerializeDestReceiver,
    typeinfo: TupleDesc,
    nattrs: c_int,
) {
    pg_func!(serialize_prepare_info);

    /* get rid of any old data */
    if !(*receiver).finfos.is_null() {
        pfree((*receiver).finfos as *mut c_void);
    }
    (*receiver).finfos = null_mut();

    (*receiver).attrinfo = typeinfo;
    (*receiver).nattrs = nattrs;
    if nattrs <= 0 {
        return;
    }

    /* int * size_t is computed in size_t */
    (*receiver).finfos =
        palloc0((nattrs as Size).wrapping_mul(size_of::<FmgrInfo>())) as *mut FmgrInfo;

    let mut i: c_int = 0;
    while i < nattrs {
        let finfo: *mut FmgrInfo = (*receiver).finfos.offset(i as isize);
        let attr: Form_pg_attribute = TupleDescAttr(typeinfo, i);
        let mut typoutput: Oid = 0;
        let mut typsend: Oid = 0;
        let mut typisvarlena: bool = false;

        if (*receiver).format == 0 {
            /* wire protocol format text */
            getTypeOutputInfo((*attr).atttypid, &raw mut typoutput, &raw mut typisvarlena);
            fmgr_info(typoutput, finfo);
        } else if (*receiver).format == 1 {
            /* wire protocol format binary */
            getTypeBinaryOutputInfo((*attr).atttypid, &raw mut typsend, &raw mut typisvarlena);
            fmgr_info(typsend, finfo);
        } else {
            /* the int8 is promoted to int */
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unsupported format code: %d", (*receiver).format as c_int)
            );
        }
        i += 1;
    }
}

/*
 * serializeAnalyzeReceive - collect tuples for EXPLAIN (SERIALIZE)
 *
 * This should match printtup() in printtup.c as closely as possible,
 * except for the addition of measurement code.
 */
unsafe extern "C" fn serializeAnalyzeReceive(
    slot: *mut TupleTableSlot,
    self_: *mut DestReceiver,
) -> bool {
    let typeinfo: TupleDesc = (*slot).tts_tupleDescriptor;
    let myState: *mut SerializeDestReceiver = self_ as *mut SerializeDestReceiver;
    let oldcontext: MemoryContext;
    let buf: StringInfo = &raw mut (*myState).buf;
    let natts: c_int = (*typeinfo).natts;
    /* uninitialized in the C */
    let mut start: instr_time = instr_time { ticks: 0 };
    /* uninitialized in the C */
    let mut end: instr_time = instr_time { ticks: 0 };
    let mut instr_start = MaybeUninit::<BufferUsage>::uninit();

    /* only measure time, buffers if requested */
    if (*(*myState).es).timing {
        INSTR_TIME_SET_CURRENT(&raw mut start);
    }
    if (*(*myState).es).buffers {
        instr_start.write((&raw const pgBufferUsage).read());
    }

    /* Set or update my derived attribute info, if needed */
    if (*myState).attrinfo != typeinfo || (*myState).nattrs != natts {
        serialize_prepare_info(myState, typeinfo, natts);
    }

    /* Make sure the tuple is fully deconstructed */
    slot_getallattrs(slot);

    /* Switch into per-row context so we can recover memory below */
    oldcontext = MemoryContextSwitchTo((*myState).tmpcontext);

    /*
     * Prepare a DataRow message (note buffer is in per-query context)
     *
     * Note that we fill a StringInfo buffer the same as printtup() does, so
     * as to capture the costs of manipulating the strings accurately.
     */
    pq_beginmessage_reuse(buf, PqMsg_DataRow as c_char);

    /* the int is converted to uint16 */
    pq_sendint16(buf, natts as uint16);

    /*
     * send the attributes of this tuple
     */
    let mut i: c_int = 0;
    while i < natts {
        let finfo: *mut FmgrInfo = (*myState).finfos.offset(i as isize);
        let attr: Datum = *(*slot).tts_values.offset(i as isize);

        if *(*slot).tts_isnull.offset(i as isize) {
            /* -1 is converted to uint32 */
            pq_sendint32(buf, -1i32 as uint32);
            i += 1;
            continue;
        }

        if (*myState).format == 0 {
            /* Text output */
            let outputstr: *mut c_char;

            outputstr = OutputFunctionCall(finfo, attr);
            /* the size_t is converted to int */
            pq_sendcountedtext(buf, outputstr, strlen(outputstr) as c_int);
        } else {
            /* Binary output */
            let outputbytes: *mut bytea;

            outputbytes = SendFunctionCall(finfo, attr);
            /*
             * VARSIZE() - VARHDRSZ is uint32 - int32 in the C, computed in
             * uint32; VARSIZE's twin gives a Size, so the difference is
             * computed in size_t and converted, which gives the same value
             * (a varlena size is below 2^30).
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
        }
        i += 1;
    }

    /*
     * We mustn't call pq_endmessage_reuse(), since that would actually send
     * the data to the client.  Just count the data, instead.  We can leave
     * the buffer alone; it'll be reset on the next iteration (as would also
     * happen in printtup()).
     */
    /* uint64 += int: the int is converted to uint64 */
    (*myState).metrics.bytesSent = (*myState)
        .metrics
        .bytesSent
        .wrapping_add((*buf).len as uint64);

    /* Return to caller's context, and flush row's temporary memory */
    MemoryContextSwitchTo(oldcontext);
    MemoryContextReset((*myState).tmpcontext);

    /* Update timing data */
    if (*(*myState).es).timing {
        INSTR_TIME_SET_CURRENT(&raw mut end);
        INSTR_TIME_ACCUM_DIFF(&raw mut (*myState).metrics.timeSpent, end, start);
    }

    /* Update buffer metrics */
    if (*(*myState).es).buffers {
        BufferUsageAccumDiff(
            &raw mut (*myState).metrics.bufferUsage,
            &raw const pgBufferUsage,
            instr_start.as_ptr(),
        );
    }

    true
}

/*
 * serializeAnalyzeStartup - start up the serializeAnalyze receiver
 */
#[allow(unused_variables)]
unsafe extern "C" fn serializeAnalyzeStartup(
    self_: *mut DestReceiver,
    operation: c_int,
    typeinfo: TupleDesc,
) {
    let receiver: *mut SerializeDestReceiver = self_ as *mut SerializeDestReceiver;

    Assert!(!(*receiver).es.is_null());

    match (*(*receiver).es).serialize {
        EXPLAIN_SERIALIZE_NONE => {
            Assert!(false);
        }
        EXPLAIN_SERIALIZE_TEXT => {
            (*receiver).format = 0; /* wire protocol format text */
        }
        EXPLAIN_SERIALIZE_BINARY => {
            (*receiver).format = 1; /* wire protocol format binary */
        }
        _ => {}
    }

    /* Create per-row temporary memory context */
    (*receiver).tmpcontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"SerializeTupleReceive",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /* The output buffer is re-used across rows, as in printtup.c */
    initStringInfo(&raw mut (*receiver).buf);

    /* Initialize results counters */
    memset(
        (&raw mut (*receiver).metrics) as *mut c_void,
        0,
        size_of::<SerializeMetrics>(),
    );
    INSTR_TIME_SET_ZERO(&raw mut (*receiver).metrics.timeSpent);
}

/*
 * serializeAnalyzeShutdown - shut down the serializeAnalyze receiver
 */
unsafe extern "C" fn serializeAnalyzeShutdown(self_: *mut DestReceiver) {
    let receiver: *mut SerializeDestReceiver = self_ as *mut SerializeDestReceiver;

    if !(*receiver).finfos.is_null() {
        pfree((*receiver).finfos as *mut c_void);
    }
    (*receiver).finfos = null_mut();

    if !(*receiver).buf.data.is_null() {
        pfree((*receiver).buf.data as *mut c_void);
    }
    (*receiver).buf.data = null_mut();

    if !(*receiver).tmpcontext.is_null() {
        MemoryContextDelete((*receiver).tmpcontext);
    }
    (*receiver).tmpcontext = null_mut();
}

/*
 * serializeAnalyzeDestroy - destroy the serializeAnalyze receiver
 */
unsafe extern "C" fn serializeAnalyzeDestroy(self_: *mut DestReceiver) {
    pfree(self_ as *mut c_void);
}

/*
 * Build a DestReceiver for EXPLAIN (SERIALIZE) instrumentation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateExplainSerializeDestReceiver(
    es: *mut ExplainState,
) -> *mut DestReceiver {
    let self_: *mut SerializeDestReceiver;

    self_ = palloc0_object::<SerializeDestReceiver>();

    (*self_).pub_.receiveSlot = Some(serializeAnalyzeReceive);
    (*self_).pub_.rStartup = Some(serializeAnalyzeStartup);
    (*self_).pub_.rShutdown = Some(serializeAnalyzeShutdown);
    (*self_).pub_.rDestroy = Some(serializeAnalyzeDestroy);
    (*self_).pub_.mydest = DestExplainSerialize;

    (*self_).es = es;

    self_ as *mut DestReceiver
}

/*
 * GetSerializationMetrics - collect metrics
 *
 * We have to be careful here since the receiver could be an IntoRel
 * receiver if the subject statement is CREATE TABLE AS.  In that
 * case, return all-zeroes stats.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSerializationMetrics(dest: *mut DestReceiver) -> SerializeMetrics {
    let mut empty = MaybeUninit::<SerializeMetrics>::uninit();

    if (*dest).mydest == DestExplainSerialize {
        return (*(dest as *mut SerializeDestReceiver)).metrics;
    }

    memset(
        empty.as_mut_ptr() as *mut c_void,
        0,
        size_of::<SerializeMetrics>(),
    );
    INSTR_TIME_SET_ZERO(&raw mut (*empty.as_mut_ptr()).timeSpent);

    empty.assume_init()
}
