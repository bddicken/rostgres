/*-------------------------------------------------------------------------
 *
 * mcxtfuncs.rs
 *	  Functions to show backend memory context.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/mcxtfuncs.rs
 *
 * Ported from mcxtfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::{null, null_mut};

use pg_sys::libc::{memcpy, memset, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(pg_get_backend_memory_contexts(_));
pg_check_decl!(pg_log_backend_memory_contexts(_));

/* ----------
 * The max bytes for showing identifiers of MemoryContext.
 * ----------
 */
const MEMORY_CONTEXT_IDENT_DISPLAY_SIZE: c_int = 1024;

/*
 * MemoryContextId
 *		Used for storage of transient identifiers for
 *		pg_get_backend_memory_contexts.
 */
#[repr(C)]
struct MemoryContextId {
    context: MemoryContext,
    context_id: c_int,
}

/*
 * int_list_to_array
 *		Convert an IntList to an array of INT4OIDs.
 */
unsafe fn int_list_to_array(list: *const List) -> Datum {
    let datum_array: *mut Datum;
    let length: c_int;
    let result_array: *mut ArrayType;

    length = list_length(list);
    datum_array = palloc_array::<Datum>(length as Size);

    foreach_int!(i, i__state, list, {
        *datum_array.offset(foreach_current_index!(i__state) as isize) = Int32GetDatum(i);
    });

    result_array = construct_array_builtin(datum_array, length, INT4OID as Oid);

    PointerGetDatum(result_array)
}

/*
 * PutMemoryContextsStatsTupleStore
 *		Add details for the given MemoryContext to 'tupstore'.
 */
unsafe fn PutMemoryContextsStatsTupleStore(
    tupstore: *mut Tuplestorestate,
    tupdesc: TupleDesc,
    context: MemoryContext,
    context_id_lookup: *mut HTAB,
) {
    pg_func!(PutMemoryContextsStatsTupleStore);
    const PG_GET_BACKEND_MEMORY_CONTEXTS_COLS: c_int = 10;

    let mut values: [Datum; PG_GET_BACKEND_MEMORY_CONTEXTS_COLS as usize] =
        [0; PG_GET_BACKEND_MEMORY_CONTEXTS_COLS as usize];
    let mut nulls: [bool; PG_GET_BACKEND_MEMORY_CONTEXTS_COLS as usize] =
        [false; PG_GET_BACKEND_MEMORY_CONTEXTS_COLS as usize];
    let mut stat = MaybeUninit::<MemoryContextCounters>::uninit();
    let mut path: *mut List = NIL;
    let mut name: *const c_char;
    let mut ident: *const c_char;
    let type_: *const c_char;

    Assert!(MemoryContextIsValid(context));

    /*
     * Figure out the transient context_id of this context and each of its
     * ancestors.
     */
    let mut cur: MemoryContext = context;
    while !cur.is_null() {
        let entry: *mut MemoryContextId;
        let mut found: bool = false;

        entry = hash_search(
            context_id_lookup,
            (&raw const cur) as *const c_void,
            HASH_FIND,
            &raw mut found,
        ) as *mut MemoryContextId;

        if !found {
            elog!(ERROR, "hash table corrupted");
        }
        path = lcons_int((*entry).context_id, path);
        cur = (*cur).parent;
    }

    /* Examine the context itself */
    memset(
        stat.as_mut_ptr() as *mut c_void,
        0,
        size_of::<MemoryContextCounters>(),
    );
    (*(*context).methods).stats.unwrap_unchecked()(
        context,
        None,
        null_mut(),
        stat.as_mut_ptr(),
        true,
    );

    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));

    name = (*context).name;
    ident = (*context).ident;

    /*
     * To be consistent with logging output, we label dynahash contexts with
     * just the hash table name as with MemoryContextStatsPrint().
     */
    if !ident.is_null() && strcmp(name, c"dynahash".as_ptr()) == 0 {
        name = ident;
        ident = null();
    }

    if !name.is_null() {
        values[0] = CStringGetTextDatum(name);
    } else {
        nulls[0] = true;
    }

    if !ident.is_null() {
        let mut idlen: c_int = strlen(ident) as c_int;
        let mut clipped_ident: [c_char; MEMORY_CONTEXT_IDENT_DISPLAY_SIZE as usize] =
            [0; MEMORY_CONTEXT_IDENT_DISPLAY_SIZE as usize];

        /*
         * Some identifiers such as SQL query string can be very long,
         * truncate oversize identifiers.
         */
        if idlen >= MEMORY_CONTEXT_IDENT_DISPLAY_SIZE {
            idlen = pg_mbcliplen(ident, idlen, MEMORY_CONTEXT_IDENT_DISPLAY_SIZE - 1);
        }

        memcpy(
            clipped_ident.as_mut_ptr() as *mut c_void,
            ident as *const c_void,
            idlen as usize,
        );
        *clipped_ident.as_mut_ptr().offset(idlen as isize) = b'\0' as c_char;
        values[1] = CStringGetTextDatum(clipped_ident.as_ptr());
    } else {
        nulls[1] = true;
    }

    match (*context).type_ {
        T_AllocSetContext => {
            type_ = c"AllocSet".as_ptr();
        }
        T_GenerationContext => {
            type_ = c"Generation".as_ptr();
        }
        T_SlabContext => {
            type_ = c"Slab".as_ptr();
        }
        T_BumpContext => {
            type_ = c"Bump".as_ptr();
        }
        _ => {
            type_ = c"???".as_ptr();
        }
    }

    values[2] = CStringGetTextDatum(type_);
    values[3] = Int32GetDatum(list_length(path)); /* level */
    values[4] = int_list_to_array(path);
    /* the counters are Size; Int64GetDatum's parameter converts them */
    values[5] = Int64GetDatum((*stat.as_ptr()).totalspace as int64);
    values[6] = Int64GetDatum((*stat.as_ptr()).nblocks as int64);
    values[7] = Int64GetDatum((*stat.as_ptr()).freespace as int64);
    values[8] = Int64GetDatum((*stat.as_ptr()).freechunks as int64);
    values[9] = Int64GetDatum(
        (*stat.as_ptr())
            .totalspace
            .wrapping_sub((*stat.as_ptr()).freespace) as int64,
    );

    tuplestore_putvalues(tupstore, tupdesc, values.as_ptr(), nulls.as_ptr());
    list_free(path);
}

/*
 * pg_get_backend_memory_contexts
 *		SQL SRF showing backend memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_backend_memory_contexts(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut context_id: c_int;
    let mut contexts: *mut List;
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();
    let context_id_lookup: *mut HTAB;

    (*ctl.as_mut_ptr()).keysize = size_of::<MemoryContext>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<MemoryContextId>();
    (*ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;

    context_id_lookup = hash_create(
        c"pg_get_backend_memory_contexts".as_ptr(),
        256,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    InitMaterializedSRF(fcinfo, 0);

    /*
     * Here we use a non-recursive algorithm to visit all MemoryContexts
     * starting with TopMemoryContext.  The reason we avoid using a recursive
     * algorithm is because we want to assign the context_id breadth-first.
     * I.e. all contexts at level 1 are assigned IDs before contexts at level
     * 2.  Because contexts closer to TopMemoryContext are less likely to
     * change, this makes the assigned context_id more stable.  Otherwise, if
     * the first child of TopMemoryContext obtained an additional grandchild,
     * the context_id for the second child of TopMemoryContext would change.
     */
    contexts = list_make1(TopMemoryContext);

    /* TopMemoryContext will always have a context_id of 1 */
    context_id = 1;

    foreach_ptr!(MemoryContextData, cur, cur__state, contexts, {
        let entry: *mut MemoryContextId;
        let mut found: bool = false;

        /*
         * Record the context_id that we've assigned to each MemoryContext.
         * PutMemoryContextsStatsTupleStore needs this to populate the "path"
         * column with the parent context_ids.
         */
        entry = hash_search(
            context_id_lookup,
            (&raw const cur) as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut MemoryContextId;
        /* entry->context_id = context_id++; */
        (*entry).context_id = context_id;
        context_id = context_id.wrapping_add(1);
        Assert!(!found);

        PutMemoryContextsStatsTupleStore(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            cur,
            context_id_lookup,
        );

        /*
         * Append all children onto the contexts list so they're processed by
         * subsequent iterations.
         */
        let mut c: MemoryContext = (*cur).firstchild;
        while !c.is_null() {
            contexts = lappend(contexts, c as *mut c_void);
            c = (*c).nextchild;
        }
    });

    hash_destroy(context_id_lookup);

    0 as Datum
}

/*
 * pg_log_backend_memory_contexts
 *		Signal a backend or an auxiliary process to log its memory contexts.
 *
 * By default, only superusers are allowed to signal to log the memory
 * contexts because allowing any users to issue this request at an unbounded
 * rate would cause lots of log messages and which can lead to denial of
 * service. Additional roles can be permitted with GRANT.
 *
 * On receipt of this signal, a backend or an auxiliary process sets the flag
 * in the signal handler, which causes the next CHECK_FOR_INTERRUPTS()
 * or process-specific interrupt handler to log the memory contexts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_log_backend_memory_contexts(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_log_backend_memory_contexts);
    let pid: c_int = PG_GETARG_INT32(fcinfo, 0);
    let mut proc: *mut PGPROC;
    #[allow(unused_assignments)] /* the C initializes procNumber and never reads that */
    let mut procNumber: ProcNumber = INVALID_PROC_NUMBER;

    /*
     * See if the process with given pid is a backend or an auxiliary process.
     */
    proc = BackendPidGetProc(pid);
    if proc.is_null() {
        proc = AuxiliaryPidGetProc(pid);
    }

    /*
     * BackendPidGetProc() and AuxiliaryPidGetProc() return NULL if the pid
     * isn't valid; but by the time we reach kill(), a process for which we
     * get a valid proc here might have terminated on its own.  There's no way
     * to acquire a lock on an arbitrary process to prevent that. But since
     * this mechanism is usually used to debug a backend or an auxiliary
     * process running and consuming lots of memory, that it might end on its
     * own first and its memory contexts are not logged is not a problem.
     */
    if proc.is_null() {
        /*
         * This is just a warning so a loop-through-resultset will not abort
         * if one backend terminated on its own during the run.
         */
        ereport!(
            WARNING,
            errmsg!("PID %d is not a PostgreSQL server process", pid)
        );
        return BoolGetDatum(false);
    }

    procNumber = GetNumberFromPGProc(proc) as ProcNumber;
    if SendProcSignal(pid, PROCSIG_LOG_MEMORY_CONTEXT, procNumber) < 0 {
        /* Again, just a warning to allow loops */
        ereport!(
            WARNING,
            errmsg!("could not send signal to process %d: %m", pid)
        );
        return BoolGetDatum(false);
    }

    BoolGetDatum(true)
}
