/* ----------
 * wait_event.rs
 *	  Wait event reporting infrastructure.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/wait_event.rs
 *
 * Ported from wait_event.c.
 *
 * NOTES
 *
 * To make pgstat_report_wait_start() and pgstat_report_wait_end() as
 * lightweight as possible, they do not check if shared memory (MyProc
 * specifically, where the wait event is stored) is already available. Instead
 * we initially set my_wait_event_info to a process local variable, which then
 * is redirected to shared memory using pgstat_set_wait_event_storage(). For
 * the same reason pgstat_track_activities is not checked - the check adds
 * more work than it saves.
 *
 * ----------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(WaitEventExtensionNew(_));
pg_check_decl!(WaitEventInjectionPointNew(_));
pg_check_decl!(GetWaitEventCustomNames(_, _));
pg_check_decl!(pgstat_set_wait_event_storage(_));
pg_check_decl!(pgstat_reset_wait_event_storage());
pg_check_decl!(pgstat_get_wait_event_type(_));
pg_check_decl!(pgstat_get_wait_event(_));

/*
 * static const char *pgstat_get_wait_activity(WaitEventActivity w);
 * static const char *pgstat_get_wait_buffer(WaitEventBuffer w);
 * static const char *pgstat_get_wait_client(WaitEventClient w);
 * static const char *pgstat_get_wait_ipc(WaitEventIPC w);
 * static const char *pgstat_get_wait_timeout(WaitEventTimeout w);
 * static const char *pgstat_get_wait_io(WaitEventIO w);
 *
 * These are defined by utils/pgstat_wait_event.c, which the build
 * generates and which the C #includes at the end of this file; their twins
 * are generated from it (pg_sys, include/utils/pgstat_wait_event.rs).
 */

static mut local_my_wait_event_info: uint32 = 0;
#[unsafe(no_mangle)]
pub static mut my_wait_event_info: *mut uint32 = &raw mut local_my_wait_event_info;

/* my_wait_event_info has the type utils/wait_event.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut uint32; 2] = [
            &raw mut pg_sys::my_wait_event_info,
            &raw mut my_wait_event_info,
        ];
    }
};

const WAIT_EVENT_CLASS_MASK: uint32 = 0xFF000000;
const WAIT_EVENT_ID_MASK: uint32 = 0x0000FFFF;

/*
 * Hash tables for storing custom wait event ids and their names in
 * shared memory.
 *
 * WaitEventCustomHashByInfo is used to find the name from wait event
 * information.  Any backend can search it to find custom wait events.
 *
 * WaitEventCustomHashByName is used to find the wait event information from a
 * name.  It is used to ensure that no duplicated entries are registered.
 *
 * For simplicity, we use the same ID counter across types of custom events.
 * We could end that anytime the need arises.
 *
 * The size of the hash table is based on the assumption that usually only a
 * handful of entries are needed, but since it's small in absolute terms
 * anyway, we leave a generous amount of headroom.
 */
static mut WaitEventCustomHashByInfo: *mut HTAB = null_mut(); /* find names from infos */
static mut WaitEventCustomHashByName: *mut HTAB = null_mut(); /* find infos from names */

const WAIT_EVENT_CUSTOM_HASH_SIZE: c_int = 128;

/* hash table entries */
#[repr(C)]
struct WaitEventCustomEntryByInfo {
    wait_event_info: uint32,                         /* hash key */
    wait_event_name: [c_char; NAMEDATALEN as usize], /* custom wait event name */
}

#[repr(C)]
struct WaitEventCustomEntryByName {
    wait_event_name: [c_char; NAMEDATALEN as usize], /* hash key */
    wait_event_info: uint32,
}

/* dynamic allocation counter for custom wait events */
#[repr(C)]
struct WaitEventCustomCounterData {
    nextId: c_int,  /* next ID to assign */
    mutex: slock_t, /* protects the counter */
}

/* layouts of the C structs (sizeof/offsetof, compiled against the C headers) */
const _: () = assert!(size_of::<WaitEventCustomEntryByInfo>() == 68);
const _: () = assert!(offset_of!(WaitEventCustomEntryByInfo, wait_event_info) == 0);
const _: () = assert!(offset_of!(WaitEventCustomEntryByInfo, wait_event_name) == 4);
const _: () = assert!(size_of::<WaitEventCustomEntryByName>() == 68);
const _: () = assert!(offset_of!(WaitEventCustomEntryByName, wait_event_name) == 0);
const _: () = assert!(offset_of!(WaitEventCustomEntryByName, wait_event_info) == 64);
const _: () = assert!(size_of::<WaitEventCustomCounterData>() == 8);
const _: () = assert!(offset_of!(WaitEventCustomCounterData, nextId) == 0);
const _: () = assert!(offset_of!(WaitEventCustomCounterData, mutex) == 4);

/* pointer to the shared memory */
static mut WaitEventCustomCounter: *mut WaitEventCustomCounterData = null_mut();

/* first event ID of custom wait events */
const WAIT_EVENT_CUSTOM_INITIAL_ID: c_int = 1;

/*
 * static uint32 WaitEventCustomNew(uint32 classId, const char *wait_event_name);
 * static const char *GetWaitEventCustomIdentifier(uint32 wait_event_info);
 *
 * static void WaitEventCustomShmemRequest(void *arg);
 * static void WaitEventCustomShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static WaitEventCustomShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(WaitEventCustomShmemRequest),
    init_fn: Some(WaitEventCustomShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* WaitEventCustomShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::WaitEventCustomShmemCallbacks,
            &raw const WaitEventCustomShmemCallbacks,
        ];
    }
};

/*
 * Register shmem space for dynamic shared hash and dynamic allocation counter.
 */
unsafe extern "C" fn WaitEventCustomShmemRequest(_arg: *mut c_void) {
    ShmemRequestStruct!(
        name: c"WaitEventCustomCounterData".as_ptr(),
        size: size_of::<WaitEventCustomCounterData>() as isize,
        ptr: (&raw mut WaitEventCustomCounter).cast::<*mut c_void>(),
    );
    ShmemRequestHash!(
        name: c"WaitEventCustom hash by wait event information".as_ptr(),
        ptr: &raw mut WaitEventCustomHashByInfo,
        nelems: WAIT_EVENT_CUSTOM_HASH_SIZE as int64,
        hash_info: HASHCTL {
            keysize: size_of::<uint32>(),
            entrysize: size_of::<WaitEventCustomEntryByInfo>(),
            ..zeroed()
        },
        hash_flags: HASH_ELEM | HASH_BLOBS,
    );
    ShmemRequestHash!(
        name: c"WaitEventCustom hash by name".as_ptr(),
        ptr: &raw mut WaitEventCustomHashByName,
        nelems: WAIT_EVENT_CUSTOM_HASH_SIZE as int64,
        /* key is a NULL-terminated string */
        hash_info: HASHCTL {
            keysize: size_of::<[c_char; NAMEDATALEN as usize]>(),
            entrysize: size_of::<WaitEventCustomEntryByName>(),
            ..zeroed()
        },
        hash_flags: HASH_ELEM | HASH_STRINGS,
    );
}

unsafe extern "C" fn WaitEventCustomShmemInit(_arg: *mut c_void) {
    /* initialize the allocation counter and its spinlock. */
    (*WaitEventCustomCounter).nextId = WAIT_EVENT_CUSTOM_INITIAL_ID;
    SpinLockInit(&raw mut (*WaitEventCustomCounter).mutex);
}

/*
 * Allocate a new event ID and return the wait event info.
 *
 * If the wait event name is already defined, this does not allocate a new
 * entry; it returns the wait event information associated to the name.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitEventExtensionNew(wait_event_name: *const c_char) -> uint32 {
    WaitEventCustomNew(PG_WAIT_EXTENSION, wait_event_name)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitEventInjectionPointNew(wait_event_name: *const c_char) -> uint32 {
    WaitEventCustomNew(PG_WAIT_INJECTIONPOINT, wait_event_name)
}

unsafe fn WaitEventCustomNew(classId: uint32, wait_event_name: *const c_char) -> uint32 {
    pg_func!(WaitEventCustomNew);

    let eventId: uint16;
    let mut found: bool = false;
    let mut entry_by_name: *mut WaitEventCustomEntryByName;
    let entry_by_info: *mut WaitEventCustomEntryByInfo;
    let wait_event_info: uint32;

    /* Check the limit of the length of the event name */
    if strlen(wait_event_name) >= NAMEDATALEN as usize {
        elog!(
            ERROR,
            "cannot use custom wait event string longer than %u characters",
            (NAMEDATALEN - 1) as c_uint
        );
    }

    /*
     * Check if the wait event info associated to the name is already defined,
     * and return it if so.
     */
    LWLockAcquire(WaitEventCustomLock(), LW_SHARED);
    entry_by_name = hash_search(
        WaitEventCustomHashByName,
        wait_event_name.cast::<c_void>(),
        HASH_FIND,
        &raw mut found,
    )
    .cast::<WaitEventCustomEntryByName>();
    LWLockRelease(WaitEventCustomLock());
    if found {
        let oldClassId: uint32;

        oldClassId = (*entry_by_name).wait_event_info & WAIT_EVENT_CLASS_MASK;
        if oldClassId != classId {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "wait event \"%s\" already exists in type \"%s\"",
                    wait_event_name,
                    pgstat_get_wait_event_type((*entry_by_name).wait_event_info)
                )
            );
        }
        return (*entry_by_name).wait_event_info;
    }

    /*
     * Allocate and register a new wait event.  Recheck if the event name
     * exists, as it could be possible that a concurrent process has inserted
     * one with the same name since the LWLock acquired again here was
     * previously released.
     */
    LWLockAcquire(WaitEventCustomLock(), LW_EXCLUSIVE);
    entry_by_name = hash_search(
        WaitEventCustomHashByName,
        wait_event_name.cast::<c_void>(),
        HASH_FIND,
        &raw mut found,
    )
    .cast::<WaitEventCustomEntryByName>();
    if found {
        let oldClassId: uint32;

        LWLockRelease(WaitEventCustomLock());
        oldClassId = (*entry_by_name).wait_event_info & WAIT_EVENT_CLASS_MASK;
        if oldClassId != classId {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!(
                    "wait event \"%s\" already exists in type \"%s\"",
                    wait_event_name,
                    pgstat_get_wait_event_type((*entry_by_name).wait_event_info)
                )
            );
        }
        return (*entry_by_name).wait_event_info;
    }

    /* Allocate a new event Id */
    SpinLockAcquire(&raw mut (*WaitEventCustomCounter).mutex);

    if (*WaitEventCustomCounter).nextId >= WAIT_EVENT_CUSTOM_HASH_SIZE {
        SpinLockRelease(&raw mut (*WaitEventCustomCounter).mutex);
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("too many custom wait events")
        );
    }

    /* eventId = WaitEventCustomCounter->nextId++; */
    eventId = (*WaitEventCustomCounter).nextId as uint16;
    (*WaitEventCustomCounter).nextId += 1;

    SpinLockRelease(&raw mut (*WaitEventCustomCounter).mutex);

    /* Register the new wait event */
    wait_event_info = classId | eventId as uint32;
    entry_by_info = hash_search(
        WaitEventCustomHashByInfo,
        (&raw const wait_event_info).cast::<c_void>(),
        HASH_ENTER,
        &raw mut found,
    )
    .cast::<WaitEventCustomEntryByInfo>();
    Assert!(!found);
    strlcpy(
        (&raw mut (*entry_by_info).wait_event_name).cast::<c_char>(),
        wait_event_name,
        size_of::<[c_char; NAMEDATALEN as usize]>() as _,
    );

    entry_by_name = hash_search(
        WaitEventCustomHashByName,
        wait_event_name.cast::<c_void>(),
        HASH_ENTER,
        &raw mut found,
    )
    .cast::<WaitEventCustomEntryByName>();
    Assert!(!found);
    (*entry_by_name).wait_event_info = wait_event_info;

    LWLockRelease(WaitEventCustomLock());

    wait_event_info
}

/*
 * Return the name of a custom wait event information.
 */
unsafe fn GetWaitEventCustomIdentifier(wait_event_info: uint32) -> *const c_char {
    pg_func!(GetWaitEventCustomIdentifier);

    let mut found: bool = false;
    let entry: *mut WaitEventCustomEntryByInfo;

    /* Built-in event? */
    if wait_event_info == PG_WAIT_EXTENSION {
        return c"Extension".as_ptr();
    }

    /* It is a user-defined wait event, so lookup hash table. */
    LWLockAcquire(WaitEventCustomLock(), LW_SHARED);
    entry = hash_search(
        WaitEventCustomHashByInfo,
        (&raw const wait_event_info).cast::<c_void>(),
        HASH_FIND,
        &raw mut found,
    )
    .cast::<WaitEventCustomEntryByInfo>();
    LWLockRelease(WaitEventCustomLock());

    if entry.is_null() {
        elog!(
            ERROR,
            "could not find custom name for wait event information %u",
            wait_event_info
        );
    }

    (&raw const (*entry).wait_event_name).cast::<c_char>()
}

/*
 * Returns a list of currently defined custom wait event names.  The result is
 * a palloc'd array, with the number of elements saved in *nwaitevents.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetWaitEventCustomNames(
    classId: uint32,
    nwaitevents: *mut c_int,
) -> *mut *mut c_char {
    let waiteventnames: *mut *mut c_char;
    let mut hentry: *mut WaitEventCustomEntryByName;
    let mut hash_seq: HASH_SEQ_STATUS = zeroed(); /* uninitialized in the C */
    let mut index: c_int;
    let els: c_int;

    LWLockAcquire(WaitEventCustomLock(), LW_SHARED);

    /* Now we can safely count the number of entries */
    els = hash_get_num_entries(WaitEventCustomHashByName) as c_int;

    /* Allocate enough space for all entries */
    waiteventnames = palloc_array::<*mut c_char>(els as Size);

    /* Now scan the hash table to copy the data */
    hash_seq_init(&raw mut hash_seq, WaitEventCustomHashByName);

    index = 0;
    loop {
        hentry = hash_seq_search(&raw mut hash_seq).cast::<WaitEventCustomEntryByName>();
        if hentry.is_null() {
            break;
        }
        if ((*hentry).wait_event_info & WAIT_EVENT_CLASS_MASK) != classId {
            continue;
        }
        *waiteventnames.offset(index as isize) =
            pstrdup((&raw const (*hentry).wait_event_name).cast::<c_char>());
        index += 1;
    }

    LWLockRelease(WaitEventCustomLock());

    *nwaitevents = index;
    waiteventnames
}

/*
 * Configure wait event reporting to report wait events to *wait_event_info.
 * *wait_event_info needs to be valid until pgstat_reset_wait_event_storage()
 * is called.
 *
 * Expected to be called during backend startup, to point my_wait_event_info
 * into shared memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_set_wait_event_storage(wait_event_info: *mut uint32) {
    my_wait_event_info = wait_event_info;
}

/*
 * Reset wait event storage location.
 *
 * Expected to be called during backend shutdown, before the location set up
 * pgstat_set_wait_event_storage() becomes invalid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_reset_wait_event_storage() {
    my_wait_event_info = &raw mut local_my_wait_event_info;
}

/* ----------
 * pgstat_get_wait_event_type() -
 *
 *	Return a string representing the current wait event type, backend is
 *	waiting on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_wait_event_type(wait_event_info: uint32) -> *const c_char {
    let classId: uint32;
    let event_type: *const c_char;

    /* report process as not waiting. */
    if wait_event_info == 0 {
        return core::ptr::null();
    }

    classId = wait_event_info & WAIT_EVENT_CLASS_MASK;

    match classId {
        PG_WAIT_LWLOCK => {
            event_type = c"LWLock".as_ptr();
        }
        PG_WAIT_LOCK => {
            event_type = c"Lock".as_ptr();
        }
        PG_WAIT_BUFFER => {
            event_type = c"Buffer".as_ptr();
        }
        PG_WAIT_ACTIVITY => {
            event_type = c"Activity".as_ptr();
        }
        PG_WAIT_CLIENT => {
            event_type = c"Client".as_ptr();
        }
        PG_WAIT_EXTENSION => {
            event_type = c"Extension".as_ptr();
        }
        PG_WAIT_IPC => {
            event_type = c"IPC".as_ptr();
        }
        PG_WAIT_TIMEOUT => {
            event_type = c"Timeout".as_ptr();
        }
        PG_WAIT_IO => {
            event_type = c"IO".as_ptr();
        }
        PG_WAIT_INJECTIONPOINT => {
            event_type = c"InjectionPoint".as_ptr();
        }
        _ => {
            event_type = c"???".as_ptr();
        }
    }

    event_type
}

/* ----------
 * pgstat_get_wait_event() -
 *
 *	Return a string representing the current wait event, backend is
 *	waiting on.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_wait_event(wait_event_info: uint32) -> *const c_char {
    let classId: uint32;
    let eventId: uint16;
    let event_name: *const c_char;

    /* report process as not waiting. */
    if wait_event_info == 0 {
        return core::ptr::null();
    }

    classId = wait_event_info & WAIT_EVENT_CLASS_MASK;
    eventId = (wait_event_info & WAIT_EVENT_ID_MASK) as uint16;

    match classId {
        PG_WAIT_LWLOCK => {
            event_name = GetLWLockIdentifier(classId, eventId);
        }
        PG_WAIT_LOCK => {
            event_name = GetLockNameFromTagType(eventId);
        }
        PG_WAIT_EXTENSION | PG_WAIT_INJECTIONPOINT => {
            event_name = GetWaitEventCustomIdentifier(wait_event_info);
        }
        PG_WAIT_BUFFER => {
            let w: WaitEventBuffer = wait_event_info as WaitEventBuffer;

            event_name = pgstat_get_wait_buffer(w);
        }
        PG_WAIT_ACTIVITY => {
            let w: WaitEventActivity = wait_event_info as WaitEventActivity;

            event_name = pgstat_get_wait_activity(w);
        }
        PG_WAIT_CLIENT => {
            let w: WaitEventClient = wait_event_info as WaitEventClient;

            event_name = pgstat_get_wait_client(w);
        }
        PG_WAIT_IPC => {
            let w: WaitEventIPC = wait_event_info as WaitEventIPC;

            event_name = pgstat_get_wait_ipc(w);
        }
        PG_WAIT_TIMEOUT => {
            let w: WaitEventTimeout = wait_event_info as WaitEventTimeout;

            event_name = pgstat_get_wait_timeout(w);
        }
        PG_WAIT_IO => {
            let w: WaitEventIO = wait_event_info as WaitEventIO;

            event_name = pgstat_get_wait_io(w);
        }
        _ => {
            event_name = c"unknown wait event".as_ptr();
        }
    }

    event_name
}

/* #include "utils/pgstat_wait_event.c": see the comment at the top */
