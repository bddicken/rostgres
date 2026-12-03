/*-------------------------------------------------------------------------
 *
 * pmchild.rs
 *	  Functions for keeping track of postmaster child processes.
 *
 * Postmaster keeps track of all child processes so that when a process exits,
 * it knows what kind of a process it was and can clean up accordingly.  Every
 * child process is allocated a PMChild struct from a fixed pool of structs.
 * The size of the pool is determined by various settings that configure how
 * many worker processes and backend connections are allowed, i.e.
 * autovacuum_worker_slots, max_worker_processes, max_wal_senders, and
 * max_connections.
 *
 * Dead-end backends are handled slightly differently.  There is no limit
 * on the number of dead-end backends, and they do not need unique IDs, so
 * their PMChild structs are allocated dynamically, not from a pool.
 *
 * The structures and functions in this file are private to the postmaster
 * process.  But note that there is an array in shared memory, managed by
 * pmsignal.c, that mirrors this.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/pmchild.rs
 *
 * Ported from pmchild.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * pmchild_pools[] and the array of slots are addressed through
 * pmchild_pools_at() and pointer arithmetic, as the C does, without a
 * bounds check (a check would panic where the C does not test).
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(MaxLivePostmasterChildren());
pg_check_decl!(InitPostmasterChildSlots());
pg_check_decl!(AssignPostmasterChildSlot(_));
pg_check_decl!(AllocDeadEndChild());
pg_check_decl!(ReleasePostmasterChildSlot(_));
pg_check_decl!(FindPostmasterChildByPid(_));

/*
 * Freelists for different kinds of child processes.  We maintain separate
 * pools for each, so that for example launching a lot of regular backends
 * cannot prevent autovacuum or an aux process from launching.
 */
#[repr(C)]
struct PMChildPool {
    size: c_int,          /* number of PMChild slots reserved for this
                           * kind of processes */
    first_slotno: c_int,  /* first slot belonging to this pool */
    freelist: dlist_head, /* currently unused PMChild entries */
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<PMChildPool>() == 24);
const _: () = assert!(offset_of!(PMChildPool, size) == 0);
const _: () = assert!(offset_of!(PMChildPool, first_slotno) == 4);
const _: () = assert!(offset_of!(PMChildPool, freelist) == 8);

/* the zero value of a static PMChildPool */
const PMCHILDPOOL_ZERO: PMChildPool = PMChildPool {
    size: 0,
    first_slotno: 0,
    freelist: dlist_head {
        head: dlist_node {
            prev: null_mut(),
            next: null_mut(),
        },
    },
};

static mut pmchild_pools: [PMChildPool; BACKEND_NUM_TYPES as usize] =
    [PMCHILDPOOL_ZERO; BACKEND_NUM_TYPES as usize];

/* NON_EXEC_STATIC int num_pmchild_slots = 0; */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub static mut num_pmchild_slots: c_int = 0;
#[cfg(not(EXEC_BACKEND))]
static mut num_pmchild_slots: c_int = 0;

/* num_pmchild_slots has the type postmaster/postmaster.h declares */
#[cfg(EXEC_BACKEND)]
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::num_pmchild_slots,
            &raw mut num_pmchild_slots,
        ];
    }
};

/*
 * List of active child processes.  This includes dead-end children.
 */
#[unsafe(no_mangle)]
pub static mut ActiveChildList: dlist_head = dlist_head {
    head: dlist_node {
        prev: null_mut(),
        next: null_mut(),
    },
};

/* ActiveChildList has the type postmaster/postmaster.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut dlist_head; 2] = [&raw mut pg_sys::ActiveChildList, &raw mut ActiveChildList];
    }
};

/*
 * Dummy pointer to persuade Valgrind that we've not leaked the array of
 * PMChild structs.  Make it global to ensure the compiler doesn't
 * optimize it away.
 */
/* #ifdef USE_VALGRIND: extern PMChild *pmchild_array; */
#[cfg(USE_VALGRIND)]
#[unsafe(no_mangle)]
pub static mut pmchild_array: *mut PMChild = null_mut();

/* &pmchild_pools[i] */
#[inline(always)]
unsafe fn pmchild_pools_at(i: usize) -> *mut PMChildPool {
    (&raw mut pmchild_pools).cast::<PMChildPool>().add(i)
}

/*
 * MaxLivePostmasterChildren
 *
 * This reports the number of postmaster child processes that can be active.
 * It includes all children except for dead-end children.  This allows the
 * array in shared memory (PMChildFlags) to have a fixed maximum size.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MaxLivePostmasterChildren() -> c_int {
    pg_func!(MaxLivePostmasterChildren);

    if num_pmchild_slots == 0 {
        elog!(ERROR, "PM child array not initialized yet");
    }
    num_pmchild_slots
}

/*
 * Initialize at postmaster startup
 *
 * Note: This is not called on crash restart.  We rely on PMChild entries to
 * remain valid through the restart process.  This is important because the
 * syslogger survives through the crash restart process, so we must not
 * invalidate its PMChild slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitPostmasterChildSlots() {
    let mut slotno: c_int;
    let slots: *mut PMChild;

    /*
     * We allow more connections here than we can have backends because some
     * might still be authenticating; they might fail auth, or some existing
     * backend might exit before the auth cycle is completed.  The exact
     * MaxConnections limit is enforced when a new backend tries to join the
     * PGPROC array.
     *
     * WAL senders start out as regular backends, so they share the same pool.
     */
    (*pmchild_pools_at(B_BACKEND as usize)).size =
        2_i32.wrapping_mul(MaxConnections.wrapping_add(max_wal_senders));

    (*pmchild_pools_at(B_AUTOVAC_WORKER as usize)).size = autovacuum_worker_slots;
    (*pmchild_pools_at(B_BG_WORKER as usize)).size = max_worker_processes;
    (*pmchild_pools_at(B_IO_WORKER as usize)).size = MAX_IO_WORKERS;

    /*
     * There can be only one of each of these running at a time.  They each
     * get their own pool of just one entry.
     */
    (*pmchild_pools_at(B_AUTOVAC_LAUNCHER as usize)).size = 1;
    (*pmchild_pools_at(B_SLOTSYNC_WORKER as usize)).size = 1;
    (*pmchild_pools_at(B_ARCHIVER as usize)).size = 1;
    (*pmchild_pools_at(B_BG_WRITER as usize)).size = 1;
    (*pmchild_pools_at(B_CHECKPOINTER as usize)).size = 1;
    (*pmchild_pools_at(B_STARTUP as usize)).size = 1;
    (*pmchild_pools_at(B_WAL_RECEIVER as usize)).size = 1;
    (*pmchild_pools_at(B_WAL_SUMMARIZER as usize)).size = 1;
    (*pmchild_pools_at(B_WAL_WRITER as usize)).size = 1;
    (*pmchild_pools_at(B_LOGGER as usize)).size = 1;

    /* The rest of the pmchild_pools are left at zero size */

    /* Count the total number of slots */
    num_pmchild_slots = 0;
    let mut i: c_int = 0;
    while i < BACKEND_NUM_TYPES {
        num_pmchild_slots = num_pmchild_slots.wrapping_add((*pmchild_pools_at(i as usize)).size);
        i += 1;
    }

    /* Allocate enough slots, and make sure Valgrind doesn't complain */
    /* int * size_t is computed in size_t */
    slots =
        palloc((num_pmchild_slots as Size).wrapping_mul(size_of::<PMChild>())).cast::<PMChild>();
    #[cfg(USE_VALGRIND)]
    {
        pmchild_array = slots;
    }

    /* Initialize them */
    slotno = 0;
    let mut btype: c_int = 0;
    while btype < BACKEND_NUM_TYPES {
        let pool = pmchild_pools_at(btype as usize);

        /* slotno < num_pmchild_slots: no overflow */
        (*pool).first_slotno = slotno + 1;
        dlist_init(&raw mut (*pool).freelist);

        let mut j: c_int = 0;
        while j < (*pool).size {
            let slot = slots.offset(slotno as isize);

            (*slot).pid = 0;
            (*slot).child_slot = slotno + 1;
            (*slot).bkend_type = B_INVALID;
            (*slot).rw = null_mut();
            (*slot).bgworker_notify = false;
            dlist_push_tail(&raw mut (*pool).freelist, &raw mut (*slot).elem);
            slotno += 1;
            j += 1;
        }
        btype += 1;
    }
    Assert!(slotno == num_pmchild_slots);

    /* Initialize other structures */
    dlist_init(&raw mut ActiveChildList);
}

/*
 * Allocate a PMChild entry for a postmaster child process of given type.
 *
 * The entry is taken from the right pool for the type.
 *
 * pmchild->child_slot in the returned struct is unique among all active child
 * processes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AssignPostmasterChildSlot(btype: BackendType) -> *mut PMChild {
    pg_func!(AssignPostmasterChildSlot);
    let freelist: *mut dlist_head;
    let pmchild: *mut PMChild;

    if (*pmchild_pools_at(btype as usize)).size == 0 {
        elog!(
            ERROR,
            "cannot allocate a PMChild slot for backend type %d",
            btype as c_int
        );
    }

    freelist = &raw mut (*pmchild_pools_at(btype as usize)).freelist;
    if dlist_is_empty(freelist) {
        return null_mut();
    }

    pmchild = dlist_container!(PMChild, elem, dlist_pop_head_node(freelist));
    (*pmchild).pid = 0;
    (*pmchild).bkend_type = btype;
    (*pmchild).rw = null_mut();
    (*pmchild).bgworker_notify = true;

    /*
     * pmchild->child_slot for each entry was initialized when the array of
     * slots was allocated.  Sanity check it.
     */
    if !((*pmchild).child_slot >= (*pmchild_pools_at(btype as usize)).first_slotno
        && (*pmchild).child_slot
            < (*pmchild_pools_at(btype as usize))
                .first_slotno
                .wrapping_add((*pmchild_pools_at(btype as usize)).size))
    {
        elog!(
            ERROR,
            "pmchild freelist for backend type %d is corrupt",
            (*pmchild).bkend_type as c_int
        );
    }

    dlist_push_head(&raw mut ActiveChildList, &raw mut (*pmchild).elem);

    /* Update the status in the shared memory array */
    MarkPostmasterChildSlotAssigned((*pmchild).child_slot);

    elog!(
        DEBUG2,
        "assigned pm child slot %d for %s",
        (*pmchild).child_slot,
        PostmasterChildName(btype)
    );

    pmchild
}

/*
 * Allocate a PMChild struct for a dead-end backend.  Dead-end children are
 * not assigned a child_slot number.  The struct is palloc'd; returns NULL if
 * out of memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AllocDeadEndChild() -> *mut PMChild {
    pg_func!(AllocDeadEndChild);
    let pmchild: *mut PMChild;

    elog!(DEBUG2, "allocating dead-end child");

    pmchild = palloc_extended(size_of::<PMChild>(), MCXT_ALLOC_NO_OOM).cast::<PMChild>();
    if !pmchild.is_null() {
        (*pmchild).pid = 0;
        (*pmchild).child_slot = 0;
        (*pmchild).bkend_type = B_DEAD_END_BACKEND;
        (*pmchild).rw = null_mut();
        (*pmchild).bgworker_notify = false;

        dlist_push_head(&raw mut ActiveChildList, &raw mut (*pmchild).elem);
    }

    pmchild
}

/*
 * Release a PMChild slot, after the child process has exited.
 *
 * Returns true if the child detached cleanly from shared memory, false
 * otherwise (see MarkPostmasterChildSlotUnassigned).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReleasePostmasterChildSlot(pmchild: *mut PMChild) -> bool {
    pg_func!(ReleasePostmasterChildSlot);

    dlist_delete(&raw mut (*pmchild).elem);
    if (*pmchild).bkend_type == B_DEAD_END_BACKEND {
        elog!(DEBUG2, "releasing dead-end backend");
        pfree(pmchild.cast::<c_void>());
        true
    } else {
        let pool: *mut PMChildPool;

        elog!(DEBUG2, "releasing pm child slot %d", (*pmchild).child_slot);

        /* WAL senders start out as regular backends, and share the pool */
        if (*pmchild).bkend_type == B_WAL_SENDER {
            pool = pmchild_pools_at(B_BACKEND as usize);
        } else {
            pool = pmchild_pools_at((*pmchild).bkend_type as usize);
        }

        /* sanity check that we return the entry to the right pool */
        if !((*pmchild).child_slot >= (*pool).first_slotno
            && (*pmchild).child_slot < (*pool).first_slotno.wrapping_add((*pool).size))
        {
            elog!(
                ERROR,
                "pmchild freelist for backend type %d is corrupt",
                (*pmchild).bkend_type as c_int
            );
        }

        dlist_push_head(&raw mut (*pool).freelist, &raw mut (*pmchild).elem);
        MarkPostmasterChildSlotUnassigned((*pmchild).child_slot)
    }
}

/*
 * Find the PMChild entry of a running child process by PID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FindPostmasterChildByPid(pid: c_int) -> *mut PMChild {
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };

    dlist_foreach!(iter, &raw mut ActiveChildList, {
        let bp: *mut PMChild = dlist_container!(PMChild, elem, iter.cur);

        if (*bp).pid == pid {
            return bp;
        }
    });
    null_mut()
}
