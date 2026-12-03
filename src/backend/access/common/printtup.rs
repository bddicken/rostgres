/*-------------------------------------------------------------------------
 *
 * printtup.rs
 *	  Routines to print out tuples to the destination (both frontend
 *	  clients and standalone backends are supported here).
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/common/printtup.rs
 *
 * Ported from printtup.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(printtup_create_DR(_));
pg_check_decl!(SetRemoteDestReceiverParams(_, _));
pg_check_decl!(SendRowDescriptionMessage(_, _, _, _));
pg_check_decl!(debugStartup(_, _, _));
pg_check_decl!(debugtup(_, _));

/*
 * static void printtup_startup(DestReceiver *self, int operation,
 *							 TupleDesc typeinfo);
 * static bool printtup(TupleTableSlot *slot, DestReceiver *self);
 * static void printtup_shutdown(DestReceiver *self);
 * static void printtup_destroy(DestReceiver *self);
 */

/* ----------------------------------------------------------------
 *		printtup / debugtup support
 * ----------------------------------------------------------------
 */

/* ----------------
 *		Private state for a printtup destination object
 *
 * NOTE: finfo is the lookup info for either typoutput or typsend, whichever
 * we are using for this column.
 * ----------------
 */
#[repr(C)]
struct PrinttupAttrInfo {
    /* Per-attribute information */
    typoutput: Oid,     /* Oid for the type's text output fn */
    typsend: Oid,       /* Oid for the type's binary output fn */
    typisvarlena: bool, /* is it varlena (ie possibly toastable)? */
    format: int16,      /* format code for this column */
    finfo: FmgrInfo,    /* Precomputed call info for output fn */
}

#[repr(C)]
struct DR_printtup {
    pub_: DestReceiver,  /* publicly-known function pointers */
    portal: Portal,      /* the Portal we are printing from */
    sendDescrip: bool,   /* send RowDescription at startup? */
    attrinfo: TupleDesc, /* The attr info we are set up for */
    nattrs: c_int,
    myinfo: *mut PrinttupAttrInfo, /* Cached info about each attr */
    buf: StringInfoData,           /* output buffer (*not* in tmpcontext) */
    tmpcontext: MemoryContext,     /* Memory context for per-row workspace */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<PrinttupAttrInfo>() == 64);
const _: () = assert!(offset_of!(PrinttupAttrInfo, typoutput) == 0);
const _: () = assert!(offset_of!(PrinttupAttrInfo, typsend) == 4);
const _: () = assert!(offset_of!(PrinttupAttrInfo, typisvarlena) == 8);
const _: () = assert!(offset_of!(PrinttupAttrInfo, format) == 10);
const _: () = assert!(offset_of!(PrinttupAttrInfo, finfo) == 16);
const _: () = assert!(size_of::<DR_printtup>() == 112);
const _: () = assert!(offset_of!(DR_printtup, pub_) == 0);
const _: () = assert!(offset_of!(DR_printtup, portal) == 40);
const _: () = assert!(offset_of!(DR_printtup, sendDescrip) == 48);
const _: () = assert!(offset_of!(DR_printtup, attrinfo) == 56);
const _: () = assert!(offset_of!(DR_printtup, nattrs) == 64);
const _: () = assert!(offset_of!(DR_printtup, myinfo) == 72);
const _: () = assert!(offset_of!(DR_printtup, buf) == 80);
const _: () = assert!(offset_of!(DR_printtup, tmpcontext) == 104);

/* ----------------
 *		Initialize: create a DestReceiver for printtup
 * ----------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn printtup_create_DR(dest: CommandDest) -> *mut DestReceiver {
    let self_: *mut DR_printtup = palloc0_object::<DR_printtup>();

    (*self_).pub_.receiveSlot = Some(printtup); /* might get changed later */
    (*self_).pub_.rStartup = Some(printtup_startup);
    (*self_).pub_.rShutdown = Some(printtup_shutdown);
    (*self_).pub_.rDestroy = Some(printtup_destroy);
    (*self_).pub_.mydest = dest;

    /*
     * Send T message automatically if DestRemote, but not if
     * DestRemoteExecute
     */
    (*self_).sendDescrip = dest == DestRemote;

    (*self_).attrinfo = null_mut();
    (*self_).nattrs = 0;
    (*self_).myinfo = null_mut();
    (*self_).buf.data = null_mut();
    (*self_).tmpcontext = null_mut();

    self_ as *mut DestReceiver
}

/*
 * Set parameters for a DestRemote (or DestRemoteExecute) receiver
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetRemoteDestReceiverParams(self_: *mut DestReceiver, portal: Portal) {
    let myState: *mut DR_printtup = self_ as *mut DR_printtup;

    Assert!((*myState).pub_.mydest == DestRemote || (*myState).pub_.mydest == DestRemoteExecute);

    (*myState).portal = portal;
}

#[allow(unused_variables)]
unsafe extern "C" fn printtup_startup(
    self_: *mut DestReceiver,
    operation: c_int,
    typeinfo: TupleDesc,
) {
    let myState: *mut DR_printtup = self_ as *mut DR_printtup;
    let portal: Portal = (*myState).portal;

    /*
     * Create I/O buffer to be used for all messages.  This cannot be inside
     * tmpcontext, since we want to re-use it across rows.
     */
    initStringInfo(&raw mut (*myState).buf);

    /*
     * Create a temporary memory context that we can reset once per row to
     * recover palloc'd memory.  This avoids any problems with leaks inside
     * datatype output routines, and should be faster than retail pfree's
     * anyway.
     */
    (*myState).tmpcontext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"printtup",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * If we are supposed to emit row descriptions, then send the tuple
     * descriptor of the tuples.
     */
    if (*myState).sendDescrip {
        SendRowDescriptionMessage(
            &raw mut (*myState).buf,
            typeinfo,
            FetchPortalTargetList(portal),
            (*portal).formats,
        );
    }

    /* ----------------
     * We could set up the derived attr info at this time, but we postpone it
     * until the first call of printtup, for 2 reasons:
     * 1. We don't waste time (compared to the old way) if there are no
     *	  tuples at all to output.
     * 2. Checking in printtup allows us to handle the case that the tuples
     *	  change type midway through (although this probably can't happen in
     *	  the current executor).
     * ----------------
     */
}

/*
 * SendRowDescriptionMessage --- send a RowDescription message to the frontend
 *
 * Notes: the TupleDesc has typically been manufactured by ExecTypeFromTL()
 * or some similar function; it does not contain a full set of fields.
 * The targetlist will be NIL when executing a utility function that does
 * not have a plan.  If the targetlist isn't NIL then it is a Query node's
 * targetlist; it is up to us to ignore resjunk columns in it.  The formats[]
 * array pointer might be NULL (if we are doing Describe on a prepared stmt);
 * send zeroes for the format codes in that case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SendRowDescriptionMessage(
    buf: StringInfo,
    typeinfo: TupleDesc,
    targetlist: *mut List,
    formats: *mut int16,
) {
    let natts: c_int = (*typeinfo).natts;
    let mut i: c_int;
    let mut tlist_item: *mut ListCell = list_head(targetlist);

    /* tuple descriptor message type */
    pq_beginmessage_reuse(buf, PqMsg_RowDescription as c_char);
    /* # of attrs in tuples */
    pq_sendint16(buf, natts as uint16);

    /*
     * Preallocate memory for the entire message to be sent. That allows to
     * use the significantly faster inline pqformat.h functions and to avoid
     * reallocations.
     *
     * Have to overestimate the size of the column-names, to account for
     * character set overhead.
     */
    /* computed in size_t (natts converted to it), passed as the int needed */
    enlargeStringInfo(
        buf,
        ((NAMEDATALEN * MAX_CONVERSION_GROWTH) as usize /* attname */
            + size_of::<Oid>() /* resorigtbl */
            + size_of::<AttrNumber>() /* resorigcol */
            + size_of::<Oid>() /* atttypid */
            + size_of::<int16>() /* attlen */
            + size_of::<int32>() /* attypmod */
            + size_of::<int16>()/* format */)
        .wrapping_mul(natts as usize) as c_int,
    );

    i = 0;
    while i < natts {
        let att: Form_pg_attribute = TupleDescAttr(typeinfo, i);
        let mut atttypid: Oid = (*att).atttypid;
        let mut atttypmod: int32 = (*att).atttypmod;
        let resorigtbl: Oid;
        let resorigcol: AttrNumber;
        let format: int16;

        /*
         * If column is a domain, send the base type and typmod instead.
         * Lookup before sending any ints, for efficiency.
         */
        atttypid = getBaseTypeAndTypmod(atttypid, &raw mut atttypmod);

        /* Do we have a non-resjunk tlist item? */
        while !tlist_item.is_null() && (*(*lfirst(tlist_item) as *mut TargetEntry)).resjunk {
            tlist_item = lnext(targetlist, tlist_item);
        }
        if !tlist_item.is_null() {
            let tle: *mut TargetEntry = *lfirst(tlist_item) as *mut TargetEntry;

            resorigtbl = (*tle).resorigtbl;
            resorigcol = (*tle).resorigcol;
            tlist_item = lnext(targetlist, tlist_item);
        } else {
            /* No info available, so send zeroes */
            resorigtbl = 0;
            resorigcol = 0;
        }

        if !formats.is_null() {
            format = *formats.offset(i as isize);
        } else {
            format = 0;
        }

        pq_writestring(buf, NameStr(&raw const (*att).attname));
        pq_writeint32(buf, resorigtbl);
        pq_writeint16(buf, resorigcol as uint16);
        pq_writeint32(buf, atttypid);
        pq_writeint16(buf, (*att).attlen as uint16);
        pq_writeint32(buf, atttypmod as uint32);
        pq_writeint16(buf, format as uint16);
        i += 1;
    }

    pq_endmessage_reuse(buf);
}

/*
 * Get the lookup info that printtup() needs
 */
unsafe fn printtup_prepare_info(myState: *mut DR_printtup, typeinfo: TupleDesc, numAttrs: c_int) {
    pg_func!(printtup_prepare_info);
    let formats: *mut int16 = (*(*myState).portal).formats;
    let mut i: c_int;

    /* get rid of any old data */
    if !(*myState).myinfo.is_null() {
        pfree((*myState).myinfo as *mut c_void);
    }
    (*myState).myinfo = null_mut();

    (*myState).attrinfo = typeinfo;
    (*myState).nattrs = numAttrs;
    if numAttrs <= 0 {
        return;
    }

    /* int * size_t: computed in size_t */
    (*myState).myinfo = palloc0((numAttrs as usize).wrapping_mul(size_of::<PrinttupAttrInfo>()))
        as *mut PrinttupAttrInfo;

    i = 0;
    while i < numAttrs {
        let thisState: *mut PrinttupAttrInfo = (*myState).myinfo.offset(i as isize);
        let format: int16 = if !formats.is_null() {
            *formats.offset(i as isize)
        } else {
            0
        };
        let attr: Form_pg_attribute = TupleDescAttr(typeinfo, i);

        (*thisState).format = format;
        if format == 0 {
            getTypeOutputInfo(
                (*attr).atttypid,
                &raw mut (*thisState).typoutput,
                &raw mut (*thisState).typisvarlena,
            );
            fmgr_info((*thisState).typoutput, &raw mut (*thisState).finfo);
        } else if format == 1 {
            getTypeBinaryOutputInfo(
                (*attr).atttypid,
                &raw mut (*thisState).typsend,
                &raw mut (*thisState).typisvarlena,
            );
            fmgr_info((*thisState).typsend, &raw mut (*thisState).finfo);
        } else {
            /* the int16 is promoted to int for %d */
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("unsupported format code: %d", format as c_int)
            );
        }
        i += 1;
    }
}

/* ----------------
 *		printtup --- send a tuple to the client
 *
 * Note: if you change this function, see also serializeAnalyzeReceive
 * in explain.c, which is meant to replicate the computations done here.
 * ----------------
 */
unsafe extern "C" fn printtup(slot: *mut TupleTableSlot, self_: *mut DestReceiver) -> bool {
    let typeinfo: TupleDesc = (*slot).tts_tupleDescriptor;
    let myState: *mut DR_printtup = self_ as *mut DR_printtup;
    let oldcontext: MemoryContext;
    let buf: StringInfo = &raw mut (*myState).buf;
    let natts: c_int = (*typeinfo).natts;
    let mut i: c_int;

    /* Set or update my derived attribute info, if needed */
    if (*myState).attrinfo != typeinfo || (*myState).nattrs != natts {
        printtup_prepare_info(myState, typeinfo, natts);
    }

    /* Make sure the tuple is fully deconstructed */
    slot_getallattrs(slot);

    /* Switch into per-row context so we can recover memory below */
    oldcontext = MemoryContextSwitchTo((*myState).tmpcontext);

    /*
     * Prepare a DataRow message (note buffer is in per-query context)
     */
    pq_beginmessage_reuse(buf, PqMsg_DataRow as c_char);

    pq_sendint16(buf, natts as uint16);

    /*
     * send the attributes of this tuple
     */
    i = 0;
    while i < natts {
        let thisState: *mut PrinttupAttrInfo = (*myState).myinfo.offset(i as isize);
        let attr: Datum = *(*slot).tts_values.offset(i as isize);

        if *(*slot).tts_isnull.offset(i as isize) {
            pq_sendint32(buf, -1i32 as uint32);
            i += 1;
            continue;
        }

        /*
         * Here we catch undefined bytes in datums that are returned to the
         * client without hitting disk; see comments at the related check in
         * PageAddItem().  This test is most useful for uncompressed,
         * non-external datums, but we're quite likely to see such here when
         * testing new C functions.
         */
        /*
         * VALGRIND_CHECK_MEM_IS_DEFINED() expands to nothing without
         * USE_VALGRIND (utils/memdebug.h), and the if has no effect then.
         * With it, there is no twin, so the build fails (RULES.md).
         */
        #[cfg(USE_VALGRIND)]
        if (*thisState).typisvarlena {
            VALGRIND_CHECK_MEM_IS_DEFINED(
                DatumGetPointer(attr),
                VARSIZE_ANY(DatumGetPointer(attr)),
            );
        }

        if (*thisState).format == 0 {
            /* Text output */
            let outputstr: *mut c_char;

            outputstr = OutputFunctionCall(&raw mut (*thisState).finfo, attr);
            /* strlen's size_t is converted to the int pq_sendcountedtext takes */
            pq_sendcountedtext(buf, outputstr, strlen(outputstr) as c_int);
        } else {
            /* Binary output */
            let outputbytes: *mut bytea;

            outputbytes = SendFunctionCall(&raw mut (*thisState).finfo, attr);
            /*
             * Size - int in the C, computed in size_t and truncated to uint32
             * by pq_sendint32(): the low 32 bits are those of the uint32
             * subtraction.
             */
            pq_sendint32(
                buf,
                (VARSIZE(outputbytes) as uint32).wrapping_sub(VARHDRSZ as uint32),
            );
            pq_sendbytes(
                buf,
                VARDATA(outputbytes) as *const c_void,
                (VARSIZE(outputbytes) as uint32).wrapping_sub(VARHDRSZ as uint32) as c_int,
            );
        }
        i += 1;
    }

    pq_endmessage_reuse(buf);

    /* Return to caller's context, and flush row's temporary memory */
    MemoryContextSwitchTo(oldcontext);
    MemoryContextReset((*myState).tmpcontext);

    true
}

/* ----------------
 *		printtup_shutdown
 * ----------------
 */
unsafe extern "C" fn printtup_shutdown(self_: *mut DestReceiver) {
    let myState: *mut DR_printtup = self_ as *mut DR_printtup;

    if !(*myState).myinfo.is_null() {
        pfree((*myState).myinfo as *mut c_void);
    }
    (*myState).myinfo = null_mut();

    (*myState).attrinfo = null_mut();

    if !(*myState).buf.data.is_null() {
        pfree((*myState).buf.data as *mut c_void);
    }
    (*myState).buf.data = null_mut();

    if !(*myState).tmpcontext.is_null() {
        MemoryContextDelete((*myState).tmpcontext);
    }
    (*myState).tmpcontext = null_mut();
}

/* ----------------
 *		printtup_destroy
 * ----------------
 */
unsafe extern "C" fn printtup_destroy(self_: *mut DestReceiver) {
    pfree(self_ as *mut c_void);
}

/* ----------------
 *		printatt
 * ----------------
 */
unsafe fn printatt(attributeId: c_uint, attributeP: Form_pg_attribute, value: *mut c_char) {
    /* the unsigned attributeId is passed to %2d as the int it is read as */
    printf!(
        "\t%2d: %s%s%s%s\t(typeid = %u, len = %d, typmod = %d, byval = %c)\n",
        attributeId as c_int,
        NameStr(&raw const (*attributeP).attname),
        if !value.is_null() {
            c" = \"".as_ptr()
        } else {
            c"".as_ptr()
        },
        if !value.is_null() {
            value as *const c_char
        } else {
            c"".as_ptr()
        },
        if !value.is_null() {
            c"\"".as_ptr()
        } else {
            c"".as_ptr()
        },
        (*attributeP).atttypid,
        (*attributeP).attlen as c_int,
        (*attributeP).atttypmod,
        (if (*attributeP).attbyval { b't' } else { b'f' }) as c_int
    );
}

/* ----------------
 *		debugStartup - prepare to print tuples for an interactive backend
 * ----------------
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn debugStartup(
    self_: *mut DestReceiver,
    operation: c_int,
    typeinfo: TupleDesc,
) {
    let natts: c_int = (*typeinfo).natts;
    let mut i: c_int;

    /*
     * show the return type of the tuples
     */
    i = 0;
    while i < natts {
        /* i < natts: the unsigned sum cannot wrap */
        printatt((i as c_uint) + 1, TupleDescAttr(typeinfo, i), null_mut());
        i += 1;
    }
    printf!("\t----\n");
}

/* ----------------
 *		debugtup - print one tuple for an interactive backend
 * ----------------
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn debugtup(slot: *mut TupleTableSlot, self_: *mut DestReceiver) -> bool {
    let typeinfo: TupleDesc = (*slot).tts_tupleDescriptor;
    let natts: c_int = (*typeinfo).natts;
    let mut i: c_int;
    let mut attr: Datum;
    let mut value: *mut c_char;
    let mut isnull: bool = false;
    let mut typoutput: Oid = 0;
    let mut typisvarlena: bool = false;

    i = 0;
    while i < natts {
        /* i < natts: i + 1 cannot overflow */
        attr = slot_getattr(slot, i + 1, &raw mut isnull);
        if isnull {
            i += 1;
            continue;
        }
        getTypeOutputInfo(
            (*TupleDescAttr(typeinfo, i)).atttypid,
            &raw mut typoutput,
            &raw mut typisvarlena,
        );

        value = OidOutputFunctionCall(typoutput, attr);

        printatt((i as c_uint) + 1, TupleDescAttr(typeinfo, i), value);
        i += 1;
    }
    printf!("\t----\n");

    true
}
