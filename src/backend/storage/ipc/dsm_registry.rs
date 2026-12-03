/*-------------------------------------------------------------------------
 *
 * dsm_registry.rs
 *	  Functions for interfacing with the dynamic shared memory registry.
 *
 * This provides a way for libraries to use shared memory without needing
 * to request it at startup time via a shmem_request_hook.  The registry
 * stores dynamic shared memory (DSM) segment handles keyed by a
 * library-specified string.
 *
 * The registry is accessed by calling GetNamedDSMSegment().  If a segment
 * with the provided name does not yet exist, it is created and initialized
 * with the provided init_callback callback function.  Otherwise,
 * GetNamedDSMSegment() simply ensures that the segment is attached to the
 * current backend.  This function guarantees that only one backend
 * initializes the segment and that all other backends just attach it.
 *
 * A DSA can be created in or retrieved from the registry by calling
 * GetNamedDSA().  As with GetNamedDSMSegment(), if a DSA with the provided
 * name does not yet exist, it is created.  Otherwise, GetNamedDSA()
 * ensures the DSA is attached to the current backend.  This function
 * guarantees that only one backend initializes the DSA and that all other
 * backends just attach it.
 *
 * A dshash table can be created in or retrieved from the registry by
 * calling GetNamedDSHash().  As with GetNamedDSMSegment(), if a hash
 * table with the provided name does not yet exist, it is created.
 * Otherwise, GetNamedDSHash() ensures the hash table is attached to the
 * current backend.  This function guarantees that only one backend
 * initializes the table and that all other backends just attach it.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/dsm_registry.rs
 *
 * Ported from dsm_registry.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * DSMRegistryEntry's anonymous union is the field __bindgen_anon_1 here
 * (the name bindgen gives such a member); `entry->dsm` is
 * `(*entry).__bindgen_anon_1.dsm`.  DSMREntryTypeNames[] is indexed through
 * a pointer, without a bounds check, as the C's subscript.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strlen};
use pg_sys::*;

pg_check_decl!(GetNamedDSMSegment(_, _, _, _, _));
pg_check_decl!(GetNamedDSA(_, _));
pg_check_decl!(GetNamedDSHash(_, _, _));
pg_check_decl!(pg_get_dsm_registry_allocations(_));

#[repr(C)]
struct DSMRegistryCtxStruct {
    dsah: dsa_handle,
    dshh: dshash_table_handle,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<DSMRegistryCtxStruct>() == 16);
const _: () = assert!(offset_of!(DSMRegistryCtxStruct, dsah) == 0);
const _: () = assert!(offset_of!(DSMRegistryCtxStruct, dshh) == 8);

static mut DSMRegistryCtx: *mut DSMRegistryCtxStruct = null_mut();

/*
 * static void DSMRegistryShmemRequest(void *arg);
 * static void DSMRegistryShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static DSMRegistryShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(DSMRegistryShmemRequest),
    init_fn: Some(DSMRegistryShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* DSMRegistryShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::DSMRegistryShmemCallbacks,
            &raw const DSMRegistryShmemCallbacks,
        ];
    }
};

#[repr(C)]
#[derive(Clone, Copy)]
struct NamedDSMState {
    handle: dsm_handle,
    size: usize,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<NamedDSMState>() == 16);
const _: () = assert!(offset_of!(NamedDSMState, handle) == 0);
const _: () = assert!(offset_of!(NamedDSMState, size) == 8);

#[repr(C)]
#[derive(Clone, Copy)]
struct NamedDSAState {
    handle: dsa_handle,
    tranche: c_int,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<NamedDSAState>() == 8);
const _: () = assert!(offset_of!(NamedDSAState, handle) == 0);
const _: () = assert!(offset_of!(NamedDSAState, tranche) == 4);

#[repr(C)]
#[derive(Clone, Copy)]
struct NamedDSHState {
    dsa_handle: dsa_handle,
    dsh_handle: dshash_table_handle,
    tranche: c_int,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<NamedDSHState>() == 24);
const _: () = assert!(offset_of!(NamedDSHState, dsa_handle) == 0);
const _: () = assert!(offset_of!(NamedDSHState, dsh_handle) == 8);
const _: () = assert!(offset_of!(NamedDSHState, tranche) == 16);

/* typedef enum DSMREntryType (an unsigned int, as clang lays it out) */
type DSMREntryType = c_uint;
const DSMR_ENTRY_TYPE_DSM: DSMREntryType = 0;
const DSMR_ENTRY_TYPE_DSA: DSMREntryType = 1;
const DSMR_ENTRY_TYPE_DSH: DSMREntryType = 2;

const _: () = assert!(size_of::<DSMREntryType>() == 4);

static DSMREntryTypeNames: [&CStr; 3] = [
    /* [DSMR_ENTRY_TYPE_DSM] = */ c"segment", /* [DSMR_ENTRY_TYPE_DSA] = */ c"area",
    /* [DSMR_ENTRY_TYPE_DSH] = */ c"hash",
];

/* union { NamedDSMState dsm; NamedDSAState dsa; NamedDSHState dsh; }; */
#[repr(C)]
#[derive(Clone, Copy)]
union DSMRegistryEntry__bindgen_ty_1 {
    dsm: NamedDSMState,
    dsa: NamedDSAState,
    dsh: NamedDSHState,
}

#[repr(C)]
struct DSMRegistryEntry {
    name: [c_char; NAMEDATALEN as usize],
    type_: DSMREntryType,
    __bindgen_anon_1: DSMRegistryEntry__bindgen_ty_1,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<DSMRegistryEntry>() == 96);
const _: () = assert!(offset_of!(DSMRegistryEntry, name) == 0);
const _: () = assert!(offset_of!(DSMRegistryEntry, type_) == 64);
const _: () = assert!(offset_of!(DSMRegistryEntry, __bindgen_anon_1) == 72);

static dsh_params: dshash_parameters = dshash_parameters {
    key_size: offset_of!(DSMRegistryEntry, type_),
    entry_size: size_of::<DSMRegistryEntry>(),
    compare_function: Some(dshash_strcmp),
    hash_function: Some(dshash_strhash),
    copy_function: Some(dshash_strcpy),
    tranche_id: LWTRANCHE_DSM_REGISTRY_HASH as c_int,
};

static mut dsm_registry_dsa: *mut dsa_area = null_mut();
static mut dsm_registry_table: *mut dshash_table = null_mut();

unsafe extern "C" fn DSMRegistryShmemRequest(_arg: *mut c_void) {
    /* the Size is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"DSM Registry Data".as_ptr(),
        size: size_of::<DSMRegistryCtxStruct>() as isize,
        ptr: (&raw mut DSMRegistryCtx).cast::<*mut c_void>(),
    );
}

unsafe extern "C" fn DSMRegistryShmemInit(_arg: *mut c_void) {
    (*DSMRegistryCtx).dsah = DSA_HANDLE_INVALID;
    (*DSMRegistryCtx).dshh = DSHASH_HANDLE_INVALID;
}

/*
 * Initialize or attach to the dynamic shared hash table that stores the DSM
 * registry entries, if not already done.  This must be called before accessing
 * the table.
 */
unsafe fn init_dsm_registry() {
    /* Quick exit if we already did this. */
    if !dsm_registry_table.is_null() {
        return;
    }

    /* Otherwise, use a lock to ensure only one process creates the table. */
    LWLockAcquire(DSMRegistryLock(), LW_EXCLUSIVE);

    if (*DSMRegistryCtx).dshh == DSHASH_HANDLE_INVALID {
        /* Initialize dynamic shared hash table for registry. */
        dsm_registry_dsa = dsa_create(LWTRANCHE_DSM_REGISTRY_DSA as c_int);
        dsm_registry_table = dshash_create(dsm_registry_dsa, &raw const dsh_params, null_mut());

        dsa_pin(dsm_registry_dsa);
        dsa_pin_mapping(dsm_registry_dsa);

        /* Store handles in shared memory for other backends to use. */
        (*DSMRegistryCtx).dsah = dsa_get_handle(dsm_registry_dsa);
        (*DSMRegistryCtx).dshh = dshash_get_hash_table_handle(dsm_registry_table);
    } else {
        /* Attach to existing dynamic shared hash table. */
        dsm_registry_dsa = dsa_attach((*DSMRegistryCtx).dsah);
        dsa_pin_mapping(dsm_registry_dsa);
        dsm_registry_table = dshash_attach(
            dsm_registry_dsa,
            &raw const dsh_params,
            (*DSMRegistryCtx).dshh,
            null_mut(),
        );
    }

    LWLockRelease(DSMRegistryLock());
}

/*
 * Initialize or attach a named DSM segment.
 *
 * This routine returns the address of the segment.  init_callback is called to
 * initialize the segment when it is first created.  'arg' is passed through to
 * the initialization callback function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNamedDSMSegment(
    name: *const c_char,
    size: usize,
    init_callback: Option<unsafe extern "C" fn(ptr: *mut c_void, arg: *mut c_void)>,
    found: *mut bool,
    arg: *mut c_void,
) -> *mut c_void {
    pg_func!(GetNamedDSMSegment);
    let entry: *mut DSMRegistryEntry;
    let oldcontext: MemoryContext;
    let ret: *mut c_void;
    let state: *mut NamedDSMState;
    let mut seg: *mut dsm_segment;

    Assert!(!found.is_null());

    if name.is_null() || *name == b'\0' as c_char {
        ereport!(ERROR, errmsg!("DSM segment name cannot be empty"));
    }

    if strlen(name) >= offset_of!(DSMRegistryEntry, type_) {
        ereport!(ERROR, errmsg!("DSM segment name too long"));
    }

    if size == 0 {
        ereport!(ERROR, errmsg!("DSM segment size must be nonzero"));
    }

    /* Be sure any local memory allocated by DSM/DSA routines is persistent. */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);

    /* Connect to the registry. */
    init_dsm_registry();

    entry = dshash_find_or_insert(dsm_registry_table, name.cast::<c_void>(), found)
        as *mut DSMRegistryEntry;
    state = &raw mut (*entry).__bindgen_anon_1.dsm;
    if !*found {
        (*entry).type_ = DSMR_ENTRY_TYPE_DSM;
        (*state).handle = DSM_HANDLE_INVALID;
        (*state).size = size;
    } else if (*entry).type_ != DSMR_ENTRY_TYPE_DSM {
        ereport!(
            ERROR,
            errmsg!("requested DSM segment does not match type of existing entry")
        );
    } else if (*state).size != size {
        ereport!(
            ERROR,
            errmsg!("requested DSM segment size does not match size of existing segment")
        );
    }

    if (*state).handle == DSM_HANDLE_INVALID {
        *found = false;

        /* Initialize the segment. */
        seg = dsm_create(size, 0);

        if init_callback.is_some() {
            init_callback.unwrap_unchecked()(dsm_segment_address(seg), arg);
        }

        dsm_pin_segment(seg);
        dsm_pin_mapping(seg);
        (*state).handle = dsm_segment_handle(seg);
    } else {
        /* If the existing segment is not already attached, attach it now. */
        seg = dsm_find_mapping((*state).handle);
        if seg.is_null() {
            seg = dsm_attach((*state).handle);
            if seg.is_null() {
                elog!(ERROR, "could not map dynamic shared memory segment");
            }

            dsm_pin_mapping(seg);
        }
    }

    ret = dsm_segment_address(seg);
    dshash_release_lock(dsm_registry_table, entry.cast::<c_void>());
    MemoryContextSwitchTo(oldcontext);

    ret
}

/*
 * Initialize or attach a named DSA.
 *
 * This routine returns a pointer to the DSA.  A new LWLock tranche ID will be
 * generated if needed.  Note that the lock tranche will be registered with the
 * provided name.  Also note that this should be called at most once for a
 * given DSA in each backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNamedDSA(name: *const c_char, found: *mut bool) -> *mut dsa_area {
    pg_func!(GetNamedDSA);
    let entry: *mut DSMRegistryEntry;
    let oldcontext: MemoryContext;
    let ret: *mut dsa_area;
    let state: *mut NamedDSAState;

    Assert!(!found.is_null());

    if name.is_null() || *name == b'\0' as c_char {
        ereport!(ERROR, errmsg!("DSA name cannot be empty"));
    }

    if strlen(name) >= offset_of!(DSMRegistryEntry, type_) {
        ereport!(ERROR, errmsg!("DSA name too long"));
    }

    /* Be sure any local memory allocated by DSM/DSA routines is persistent. */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);

    /* Connect to the registry. */
    init_dsm_registry();

    entry = dshash_find_or_insert(dsm_registry_table, name.cast::<c_void>(), found)
        as *mut DSMRegistryEntry;
    state = &raw mut (*entry).__bindgen_anon_1.dsa;
    if !*found {
        (*entry).type_ = DSMR_ENTRY_TYPE_DSA;
        (*state).handle = DSA_HANDLE_INVALID;
        (*state).tranche = -1;
    } else if (*entry).type_ != DSMR_ENTRY_TYPE_DSA {
        ereport!(
            ERROR,
            errmsg!("requested DSA does not match type of existing entry")
        );
    }

    if (*state).tranche == -1 {
        *found = false;

        /* Initialize the LWLock tranche for the DSA. */
        (*state).tranche = LWLockNewTrancheId(name);
    }

    if (*state).handle == DSA_HANDLE_INVALID {
        *found = false;

        /* Initialize the DSA. */
        ret = dsa_create((*state).tranche);
        dsa_pin(ret);
        dsa_pin_mapping(ret);

        /* Store handle for other backends to use. */
        (*state).handle = dsa_get_handle(ret);
    } else if dsa_is_attached((*state).handle) {
        ereport!(
            ERROR,
            errmsg!("requested DSA already attached to current process")
        );
    } else {
        /* Attach to existing DSA. */
        ret = dsa_attach((*state).handle);
        dsa_pin_mapping(ret);
    }

    dshash_release_lock(dsm_registry_table, entry.cast::<c_void>());
    MemoryContextSwitchTo(oldcontext);

    ret
}

/*
 * Initialize or attach a named dshash table.
 *
 * This routine returns the address of the table.  The tranche_id member of
 * params is ignored; a new LWLock tranche ID will be generated if needed.
 * Note that the lock tranche will be registered with the provided name.  Also
 * note that this should be called at most once for a given table in each
 * backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNamedDSHash(
    name: *const c_char,
    params: *const dshash_parameters,
    found: *mut bool,
) -> *mut dshash_table {
    pg_func!(GetNamedDSHash);
    let entry: *mut DSMRegistryEntry;
    let oldcontext: MemoryContext;
    let ret: *mut dshash_table;
    let dsh_state: *mut NamedDSHState;

    Assert!(!params.is_null());
    Assert!(!found.is_null());

    if name.is_null() || *name == b'\0' as c_char {
        ereport!(ERROR, errmsg!("DSHash name cannot be empty"));
    }

    if strlen(name) >= offset_of!(DSMRegistryEntry, type_) {
        ereport!(ERROR, errmsg!("DSHash name too long"));
    }

    /* Be sure any local memory allocated by DSM/DSA routines is persistent. */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);

    /* Connect to the registry. */
    init_dsm_registry();

    entry = dshash_find_or_insert(dsm_registry_table, name.cast::<c_void>(), found)
        as *mut DSMRegistryEntry;
    dsh_state = &raw mut (*entry).__bindgen_anon_1.dsh;
    if !*found {
        (*entry).type_ = DSMR_ENTRY_TYPE_DSH;
        (*dsh_state).dsa_handle = DSA_HANDLE_INVALID;
        (*dsh_state).dsh_handle = DSHASH_HANDLE_INVALID;
        (*dsh_state).tranche = -1;
    } else if (*entry).type_ != DSMR_ENTRY_TYPE_DSH {
        ereport!(
            ERROR,
            errmsg!("requested DSHash does not match type of existing entry")
        );
    }

    if (*dsh_state).tranche == -1 {
        *found = false;

        /* Initialize the LWLock tranche for the hash table. */
        (*dsh_state).tranche = LWLockNewTrancheId(name);
    }

    if (*dsh_state).dsa_handle == DSA_HANDLE_INVALID {
        let mut params_copy: MaybeUninit<dshash_parameters> = MaybeUninit::uninit();
        let dsa: *mut dsa_area;

        *found = false;

        /* Initialize the DSA for the hash table. */
        dsa = dsa_create((*dsh_state).tranche);

        /* Initialize the dshash table. */
        memcpy(
            params_copy.as_mut_ptr().cast::<c_void>(),
            params.cast::<c_void>(),
            size_of::<dshash_parameters>(),
        );
        (*params_copy.as_mut_ptr()).tranche_id = (*dsh_state).tranche;
        ret = dshash_create(dsa, params_copy.as_ptr(), null_mut());

        dsa_pin(dsa);
        dsa_pin_mapping(dsa);

        /* Store handles for other backends to use. */
        (*dsh_state).dsa_handle = dsa_get_handle(dsa);
        (*dsh_state).dsh_handle = dshash_get_hash_table_handle(ret);
    } else if dsa_is_attached((*dsh_state).dsa_handle) {
        ereport!(
            ERROR,
            errmsg!("requested DSHash already attached to current process")
        );
    } else {
        let dsa: *mut dsa_area;

        /* XXX: Should we verify params matches what table was created with? */

        /* Attach to existing DSA for the hash table. */
        dsa = dsa_attach((*dsh_state).dsa_handle);
        dsa_pin_mapping(dsa);

        /* Attach to existing dshash table. */
        ret = dshash_attach(dsa, params, (*dsh_state).dsh_handle, null_mut());
    }

    dshash_release_lock(dsm_registry_table, entry.cast::<c_void>());
    MemoryContextSwitchTo(oldcontext);

    ret
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_dsm_registry_allocations(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut entry: *mut DSMRegistryEntry;
    let oldcontext: MemoryContext;
    let mut status: MaybeUninit<dshash_seq_status> = MaybeUninit::uninit();

    InitMaterializedSRF(fcinfo, MAT_SRF_USE_EXPECTED_DESC as uint32);

    /* Be sure any local memory allocated by DSM/DSA routines is persistent. */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);
    init_dsm_registry();
    MemoryContextSwitchTo(oldcontext);

    dshash_seq_init(status.as_mut_ptr(), dsm_registry_table, false);
    loop {
        entry = dshash_seq_next(status.as_mut_ptr()) as *mut DSMRegistryEntry;
        if entry.is_null() {
            break;
        }
        /* uninitialized in the C; each element is set below */
        let mut vals: [Datum; 3] = [0; 3];
        let mut nulls: [bool; 3] = [false; 3];

        vals[0] = CStringGetTextDatum((&raw const (*entry).name).cast::<c_char>());
        /* DSMREntryTypeNames[entry->type] */
        vals[1] = CStringGetTextDatum(
            (*DSMREntryTypeNames.as_ptr().add((*entry).type_ as usize)).as_ptr(),
        );

        /* Be careful to only return the sizes of initialized entries. */
        if (*entry).type_ == DSMR_ENTRY_TYPE_DSM
            && (*entry).__bindgen_anon_1.dsm.handle != DSM_HANDLE_INVALID
        {
            /* the size_t is converted to int64 */
            vals[2] = Int64GetDatum((*entry).__bindgen_anon_1.dsm.size as int64);
        } else if (*entry).type_ == DSMR_ENTRY_TYPE_DSA
            && (*entry).__bindgen_anon_1.dsa.handle != DSA_HANDLE_INVALID
        {
            /* the size_t is converted to int64 */
            vals[2] = Int64GetDatum(dsa_get_total_size_from_handle(
                (*entry).__bindgen_anon_1.dsa.handle,
            ) as int64);
        } else if (*entry).type_ == DSMR_ENTRY_TYPE_DSH
            && (*entry).__bindgen_anon_1.dsh.dsa_handle != DSA_HANDLE_INVALID
        {
            /* the size_t is converted to int64 */
            vals[2] = Int64GetDatum(dsa_get_total_size_from_handle(
                (*entry).__bindgen_anon_1.dsh.dsa_handle,
            ) as int64);
        } else {
            nulls[2] = true;
        }

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            vals.as_ptr(),
            nulls.as_ptr(),
        );
    }
    dshash_seq_term(status.as_mut_ptr());

    0 as Datum
}
