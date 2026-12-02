/*-------------------------------------------------------------------------
 *
 * evtcache.rs
 *	  Special-purpose cache for event trigger data.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/evtcache.rs
 *
 * Ported from evtcache.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(EventCacheLookup(_));

/* typedef enum { ... } EventTriggerCacheStateType; */
type EventTriggerCacheStateType = c_uint;
const ETCS_NEEDS_REBUILD: EventTriggerCacheStateType = 0;
const ETCS_REBUILD_STARTED: EventTriggerCacheStateType = 1;
const ETCS_VALID: EventTriggerCacheStateType = 2;

#[repr(C)]
struct EventTriggerCacheEntry {
    event: EventTriggerEvent,
    triggerlist: *mut List,
}

/* The C's layout: sizeof and offsetof from the C compiler. */
const _: () = assert!(size_of::<EventTriggerEvent>() == 4);
const _: () = assert!(size_of::<EventTriggerCacheEntry>() == 16);
const _: () = assert!(offset_of!(EventTriggerCacheEntry, event) == 0);
const _: () = assert!(offset_of!(EventTriggerCacheEntry, triggerlist) == 8);

static mut EventTriggerCache: *mut HTAB = null_mut();
static mut EventTriggerCacheContext: MemoryContext = null_mut();
static mut EventTriggerCacheState: EventTriggerCacheStateType = ETCS_NEEDS_REBUILD;

/*
 * Search the event cache by trigger event.
 *
 * Note that the caller had better copy any data it wants to keep around
 * across any operation that might touch a system catalog into some other
 * memory context, since a cache reset could blow the return value away.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EventCacheLookup(event: EventTriggerEvent) -> *mut List {
    let entry: *mut EventTriggerCacheEntry;

    if EventTriggerCacheState != ETCS_VALID {
        BuildEventTriggerCache();
    }
    entry = hash_search(
        EventTriggerCache,
        &raw const event as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut EventTriggerCacheEntry;
    if !entry.is_null() {
        (*entry).triggerlist
    } else {
        NIL
    }
}

/*
 * Rebuild the event trigger cache.
 */
unsafe fn BuildEventTriggerCache() {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();
    let cache: *mut HTAB;
    let rel: Relation;
    let irel: Relation;
    let scan: SysScanDesc;

    if !EventTriggerCacheContext.is_null() {
        /*
         * Free up any memory already allocated in EventTriggerCacheContext.
         * This can happen either because a previous rebuild failed, or
         * because an invalidation happened before the rebuild was complete.
         */
        MemoryContextReset(EventTriggerCacheContext);
    } else {
        /*
         * This is our first time attempting to build the cache, so we need to
         * set up the memory context and register a syscache callback to
         * capture future invalidation events.
         */
        if CacheMemoryContext.is_null() {
            CreateCacheMemoryContext();
        }
        EventTriggerCacheContext = AllocSetContextCreate(
            CacheMemoryContext,
            c"EventTriggerCache",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        CacheRegisterSyscacheCallback(
            EVENTTRIGGEROID,
            Some(InvalidateEventCacheCallback),
            0 as Datum,
        );
    }

    /* Prevent the memory context from being nuked while we're rebuilding. */
    EventTriggerCacheState = ETCS_REBUILD_STARTED;

    /* Create new hash table. */
    (*ctl.as_mut_ptr()).keysize = size_of::<EventTriggerEvent>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<EventTriggerCacheEntry>();
    (*ctl.as_mut_ptr()).hcxt = EventTriggerCacheContext;
    cache = hash_create(
        c"EventTriggerCacheHash".as_ptr(),
        32,
        ctl.as_ptr(),
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    /*
     * Prepare to scan pg_event_trigger in name order.
     */
    rel = relation_open(EventTriggerRelationId as Oid, AccessShareLock as LOCKMODE);
    irel = index_open(EventTriggerNameIndexId as Oid, AccessShareLock as LOCKMODE);
    scan = systable_beginscan_ordered(rel, irel, null_mut(), 0, null_mut());

    /*
     * Build a cache item for each pg_event_trigger tuple, and append each one
     * to the appropriate cache entry.
     */
    loop {
        let tup: HeapTuple;
        let form: Form_pg_event_trigger;
        let evtevent: *mut c_char;
        let event: EventTriggerEvent;
        let item: *mut EventTriggerCacheItem;
        let evttags: Datum;
        let mut evttags_isnull: bool = false;
        let entry: *mut EventTriggerCacheEntry;
        let mut found: bool = false;
        let oldcontext: MemoryContext;

        /* Get next tuple. */
        tup = systable_getnext_ordered(scan, ForwardScanDirection);
        if !HeapTupleIsValid(tup) {
            break;
        }

        /* Skip trigger if disabled. */
        form = GETSTRUCT(tup) as Form_pg_event_trigger;
        if (*form).evtenabled == TRIGGER_DISABLED as c_char {
            continue;
        }

        /* Decode event name. */
        evtevent = NameStr(&raw const (*form).evtevent);
        if strcmp(evtevent, c"ddl_command_start".as_ptr()) == 0 {
            event = EVT_DDLCommandStart;
        } else if strcmp(evtevent, c"ddl_command_end".as_ptr()) == 0 {
            event = EVT_DDLCommandEnd;
        } else if strcmp(evtevent, c"sql_drop".as_ptr()) == 0 {
            event = EVT_SQLDrop;
        } else if strcmp(evtevent, c"table_rewrite".as_ptr()) == 0 {
            event = EVT_TableRewrite;
        } else if strcmp(evtevent, c"login".as_ptr()) == 0 {
            event = EVT_Login;
        } else {
            continue;
        }

        /* Switch to correct memory context. */
        oldcontext = MemoryContextSwitchTo(EventTriggerCacheContext);

        /* Allocate new cache item. */
        item = palloc0_object::<EventTriggerCacheItem>();
        (*item).fnoid = (*form).evtfoid;
        (*item).enabled = (*form).evtenabled;

        /* Decode and sort tags array. */
        evttags = heap_getattr(
            tup,
            Anum_pg_event_trigger_evttags as c_int,
            RelationGetDescr(rel),
            &raw mut evttags_isnull,
        );
        if !evttags_isnull {
            (*item).tagset = DecodeTextArrayToBitmapset(evttags);
        }

        /* Add to cache entry. */
        entry = hash_search(
            cache,
            &raw const event as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut EventTriggerCacheEntry;
        if found {
            (*entry).triggerlist = lappend((*entry).triggerlist, item as *mut c_void);
        } else {
            (*entry).triggerlist = list_make1(item);
        }

        /* Restore previous memory context. */
        MemoryContextSwitchTo(oldcontext);
    }

    /* Done with pg_event_trigger scan. */
    systable_endscan_ordered(scan);
    index_close(irel, AccessShareLock as LOCKMODE);
    relation_close(rel, AccessShareLock as LOCKMODE);

    /* Install new cache. */
    EventTriggerCache = cache;

    /*
     * If the cache has been invalidated since we entered this routine, we
     * still use and return the cache we just finished constructing, to avoid
     * infinite loops, but we leave the cache marked stale so that we'll
     * rebuild it again on next access.  Otherwise, we mark the cache valid.
     */
    if EventTriggerCacheState == ETCS_REBUILD_STARTED {
        EventTriggerCacheState = ETCS_VALID;
    }
}

/*
 * Decode text[] to a Bitmapset of CommandTags.
 *
 * We could avoid a bit of overhead here if we were willing to duplicate some
 * of the logic from deconstruct_array, but it doesn't seem worth the code
 * complexity.
 */
unsafe fn DecodeTextArrayToBitmapset(array: Datum) -> *mut Bitmapset {
    pg_func!(DecodeTextArrayToBitmapset);
    let arr: *mut ArrayType = DatumGetArrayTypeP(array);
    let mut elems: *mut Datum = null_mut();
    let mut bms: *mut Bitmapset;
    let mut i: c_int;
    let mut nelems: c_int = 0;

    if ARR_NDIM(arr) != 1 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != TEXTOID as Oid {
        elog!(ERROR, "expected 1-D text array");
    }
    deconstruct_array_builtin(
        arr,
        TEXTOID as Oid,
        &raw mut elems,
        null_mut(),
        &raw mut nelems,
    );

    bms = null_mut();
    i = 0;
    while i < nelems {
        let str: *mut c_char = TextDatumGetCString(*elems.add(i as usize));

        bms = bms_add_member(bms, GetCommandTagEnum(str) as c_int);
        pfree(str as *mut c_void);
        i += 1;
    }

    pfree(elems as *mut c_void);
    if arr as Pointer != DatumGetPointer(array) {
        pfree(arr as *mut c_void);
    }

    bms
}

/*
 * Flush all cache entries when pg_event_trigger is updated.
 *
 * This should be rare enough that we don't need to be very granular about
 * it, so we just blow away everything, which also avoids the possibility of
 * memory leaks.
 *
 * A static function, but registered with CacheRegisterSyscacheCallback() as
 * a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* the arguments are unused, as in the C */
unsafe extern "C" fn InvalidateEventCacheCallback(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    /*
     * If the cache isn't valid, then there might be a rebuild in progress, so
     * we can't immediately blow it away.  But it's advantageous to do this
     * when possible, so as to immediately free memory.
     */
    if EventTriggerCacheState == ETCS_VALID {
        MemoryContextReset(EventTriggerCacheContext);
        EventTriggerCache = null_mut();
    }

    /* Mark cache for rebuild. */
    EventTriggerCacheState = ETCS_NEEDS_REBUILD;
}
