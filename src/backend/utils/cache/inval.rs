/*-------------------------------------------------------------------------
 *
 * inval.rs
 *	  POSTGRES cache invalidation dispatcher code.
 *
 *	This is subtle stuff, so pay attention:
 *
 *	When a tuple is updated or deleted, our standard visibility rules
 *	consider that it is *still valid* so long as we are in the same command,
 *	ie, until the next CommandCounterIncrement() or transaction commit.
 *	(See access/heap/heapam_visibility.c, and note that system catalogs are
 *  generally scanned under the most current snapshot available, rather than
 *  the transaction snapshot.)	At the command boundary, the old tuple stops
 *	being valid and the new version, if any, becomes valid.  Therefore,
 *	we cannot simply flush a tuple from the system caches during heap_update()
 *	or heap_delete().  The tuple is still good at that point; what's more,
 *	even if we did flush it, it might be reloaded into the caches by a later
 *	request in the same command.  So the correct behavior is to keep a list
 *	of outdated (updated/deleted) tuples and then do the required cache
 *	flushes at the next command boundary.  We must also keep track of
 *	inserted tuples so that we can flush "negative" cache entries that match
 *	the new tuples; again, that mustn't happen until end of command.
 *
 *	Once we have finished the command, we still need to remember inserted
 *	tuples (including new versions of updated tuples), so that we can flush
 *	them from the caches if we abort the transaction.  Similarly, we'd better
 *	be able to flush "negative" cache entries that may have been loaded in
 *	place of deleted tuples, so we still need the deleted ones too.
 *
 *	If we successfully complete the transaction, we have to broadcast all
 *	these invalidation events to other backends (via the SI message queue)
 *	so that they can flush obsolete entries from their caches.  Note we have
 *	to record the transaction commit before sending SI messages, otherwise
 *	the other backends won't see our updated tuples as good.
 *
 *	When a subtransaction aborts, we can process and discard any events
 *	it has queued.  When a subtransaction commits, we just add its events
 *	to the pending lists of the parent transaction.
 *
 *	In short, we need to remember until xact end every insert or delete
 *	of a tuple that might be in the system caches.  Updates are treated as
 *	two events, delete + insert, for simplicity.  (If the update doesn't
 *	change the tuple hash value, catcache.c optimizes this into one event.)
 *
 *	We do not need to register EVERY tuple operation in this way, just those
 *	on tuples in relations that have associated catcaches.  We do, however,
 *	have to register every operation on every tuple that *could* be in a
 *	catcache, whether or not it currently is in our cache.  Also, if the
 *	tuple is in a relation that has multiple catcaches, we need to register
 *	an invalidation message for each such catcache.  catcache.c's
 *	PrepareToInvalidateCacheTuple() routine provides the knowledge of which
 *	catcaches may need invalidation for a given tuple.
 *
 *	Also, whenever we see an operation on a pg_class, pg_attribute, or
 *	pg_index tuple, we register a relcache flush operation for the relation
 *	described by that tuple (as specified in CacheInvalidateHeapTuple()).
 *	Likewise for pg_constraint tuples for foreign keys on relations.
 *
 *	We keep the relcache flush requests in lists separate from the catcache
 *	tuple flush requests.  This allows us to issue all the pending catcache
 *	flushes before we issue relcache flushes, which saves us from loading
 *	a catcache tuple during relcache load only to flush it again right away.
 *	Also, we avoid queuing multiple relcache flush requests for the same
 *	relation, since a relcache flush is relatively expensive to do.
 *	(XXX is it worth testing likewise for duplicate catcache flush entries?
 *	Probably not.)
 *
 *	Many subsystems own higher-level caches that depend on relcache and/or
 *	catcache, and they register callbacks here to invalidate their caches.
 *	While building a higher-level cache entry, a backend may receive a
 *	callback for the being-built entry or one of its dependencies.  This
 *	implies the new higher-level entry would be born stale, and it might
 *	remain stale for the life of the backend.  Many caches do not prevent
 *	that.  They rely on DDL for can't-miss catalog changes taking
 *	AccessExclusiveLock on suitable objects.  (For a change made with less
 *	locking, backends might never read the change.)  The relation cache,
 *	however, needs to reflect changes from CREATE INDEX CONCURRENTLY no later
 *	than the beginning of the next transaction.  Hence, when a relevant
 *	invalidation callback arrives during a build, relcache.c reattempts that
 *	build.  Caches with similar needs could do likewise.
 *
 *	If a relcache flush is issued for a system relation that we preload
 *	from the relcache init file, we must also delete the init file so that
 *	it will be rebuilt during the next backend restart.  The actual work of
 *	manipulating the init file is in relcache.c, but we keep track of the
 *	need for it here.
 *
 *	Currently, inval messages are sent without regard for the possibility
 *	that the object described by the catalog tuple might be a session-local
 *	object such as a temporary table.  This is because (1) this code has
 *	no practical way to tell the difference, and (2) it is not certain that
 *	other backends don't have catalog cache or even relcache entries for
 *	such tables, anyway; there is nothing that prevents that.  It might be
 *	worth trying to avoid sending such inval traffic in the future, if those
 *	problems can be overcome cheaply.
 *
 *	When making a nontransactional change to a cacheable object, we must
 *	likewise send the invalidation immediately, before ending the change's
 *	critical section.  This includes inplace heap updates, relmap, and smgr.
 *
 *	When effective_wal_level is 'logical', write invalidations into WAL at
 *	each command end to support the decoding of the in-progress transactions.
 *	See CommandEndInvalidationMessages.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/cache/inval.rs
 *
 * Ported from inval.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null_mut, read_volatile};

use pg_sys::libc::{memcpy, memset};
use pg_sys::*;

pg_check_decl!(InvalidateSystemCachesExtended(_));
pg_check_decl!(LocalExecuteInvalidationMessage(_));
pg_check_decl!(InvalidateSystemCaches());
pg_check_decl!(AcceptInvalidationMessages());
pg_check_decl!(PostPrepare_Inval());
pg_check_decl!(xactGetCommittedInvalidationMessages(_, _));
pg_check_decl!(inplaceGetInvalidationMessages(_, _));
pg_check_decl!(ProcessCommittedInvalidationMessages(_, _, _, _, _));
pg_check_decl!(AtEOXact_Inval(_));
pg_check_decl!(PreInplace_Inval());
pg_check_decl!(AtInplace_Inval());
pg_check_decl!(ForgetInplace_Inval());
pg_check_decl!(AtEOSubXact_Inval(_));
pg_check_decl!(CommandEndInvalidationMessages());
pg_check_decl!(CacheInvalidateHeapTuple(_, _, _));
pg_check_decl!(CacheInvalidateHeapTupleInplace(_, _));
pg_check_decl!(CacheInvalidateCatalog(_));
pg_check_decl!(CacheInvalidateRelcache(_));
pg_check_decl!(CacheInvalidateRelcacheAll());
pg_check_decl!(CacheInvalidateRelcacheByTuple(_));
pg_check_decl!(CacheInvalidateRelcacheByRelid(_));
pg_check_decl!(CacheInvalidateRelSync(_));
pg_check_decl!(CacheInvalidateRelSyncAll());
pg_check_decl!(CacheInvalidateSmgr(_));
pg_check_decl!(CacheInvalidateRelmap(_));
pg_check_decl!(CacheRegisterSyscacheCallback(_, _, _));
pg_check_decl!(CacheRegisterRelcacheCallback(_, _));
pg_check_decl!(CacheRegisterRelSyncCallback(_, _));
pg_check_decl!(CallSyscacheCallbacks(_, _));
pg_check_decl!(CallRelSyncCallbacks(_));
pg_check_decl!(LogLogicalInvalidations());

/*
 * Pending requests are stored as ready-to-send SharedInvalidationMessages.
 * We keep the messages themselves in arrays in TopTransactionContext (there
 * are separate arrays for catcache and relcache messages).  For transactional
 * messages, control information is kept in a chain of TransInvalidationInfo
 * structs, also allocated in TopTransactionContext.  (We could keep a
 * subtransaction's TransInvalidationInfo in its CurTransactionContext; but
 * that's more wasteful not less so, since in very many scenarios it'd be the
 * only allocation in the subtransaction's CurTransactionContext.)  For
 * inplace update messages, control information appears in an
 * InvalidationInfo, allocated in CurrentMemoryContext.
 *
 * We can store the message arrays densely, and yet avoid moving data around
 * within an array, because within any one subtransaction we need only
 * distinguish between messages emitted by prior commands and those emitted
 * by the current command.  Once a command completes and we've done local
 * processing on its messages, we can fold those into the prior-commands
 * messages just by changing array indexes in the TransInvalidationInfo
 * struct.  Similarly, we need distinguish messages of prior subtransactions
 * from those of the current subtransaction only until the subtransaction
 * completes, after which we adjust the array indexes in the parent's
 * TransInvalidationInfo to include the subtransaction's messages.  Inplace
 * invalidations don't need a concept of command or subtransaction boundaries,
 * since we send them during the WAL insertion critical section.
 *
 * The ordering of the individual messages within a command's or
 * subtransaction's output is not considered significant, although this
 * implementation happens to preserve the order in which they were queued.
 * (Previous versions of this code did not preserve it.)
 *
 * For notational convenience, control information is kept in two-element
 * arrays, the first for catcache messages and the second for relcache
 * messages.
 */
const CatCacheMsgs: c_int = 0;
const RelCacheMsgs: c_int = 1;

/* Pointers to main arrays in TopTransactionContext */
#[repr(C)]
#[derive(Clone, Copy)]
struct InvalMessageArray {
    msgs: *mut SharedInvalidationMessage, /* palloc'd array (can be expanded) */
    maxmsgs: c_int,                       /* current allocated size of array */
}

static mut InvalMessageArrays: [InvalMessageArray; 2] = [InvalMessageArray {
    msgs: null_mut(),
    maxmsgs: 0,
}; 2];

/* Control information for one logical group of messages */
#[repr(C)]
struct InvalidationMsgsGroup {
    firstmsg: [c_int; 2], /* first index in relevant array */
    nextmsg: [c_int; 2],  /* last+1 index */
}

/* Macros to help preserve InvalidationMsgsGroup abstraction */

/*
 * The C's SetSubGroupToFollow(targetgroup, priorgroup, subgroup):
 *
 *	(targetgroup)->firstmsg[subgroup] =
 *		(targetgroup)->nextmsg[subgroup] =
 *		(priorgroup)->nextmsg[subgroup];
 */
unsafe fn SetSubGroupToFollow(
    targetgroup: *mut InvalidationMsgsGroup,
    priorgroup: *const InvalidationMsgsGroup,
    subgroup: c_int,
) {
    (*targetgroup).nextmsg[subgroup as usize] = (*priorgroup).nextmsg[subgroup as usize];
    (*targetgroup).firstmsg[subgroup as usize] = (*targetgroup).nextmsg[subgroup as usize];
}

/* The C's SetGroupToFollow(targetgroup, priorgroup) */
unsafe fn SetGroupToFollow(
    targetgroup: *mut InvalidationMsgsGroup,
    priorgroup: *const InvalidationMsgsGroup,
) {
    SetSubGroupToFollow(targetgroup, priorgroup, CatCacheMsgs);
    SetSubGroupToFollow(targetgroup, priorgroup, RelCacheMsgs);
}

/*
 * The C's NumMessagesInSubGroup(group, subgroup):
 *	((group)->nextmsg[subgroup] - (group)->firstmsg[subgroup])
 */
unsafe fn NumMessagesInSubGroup(group: *const InvalidationMsgsGroup, subgroup: c_int) -> c_int {
    (*group).nextmsg[subgroup as usize] - (*group).firstmsg[subgroup as usize]
}

/* The C's NumMessagesInGroup(group) */
unsafe fn NumMessagesInGroup(group: *const InvalidationMsgsGroup) -> c_int {
    NumMessagesInSubGroup(group, CatCacheMsgs) + NumMessagesInSubGroup(group, RelCacheMsgs)
}

/*----------------
 * Transactional invalidation messages are divided into two groups:
 *	1) events so far in current command, not yet reflected to caches.
 *	2) events in previous commands of current transaction; these have
 *	   been reflected to local caches, and must be either broadcast to
 *	   other backends or rolled back from local cache when we commit
 *	   or abort the transaction.
 * Actually, we need such groups for each level of nested transaction,
 * so that we can discard events from an aborted subtransaction.  When
 * a subtransaction commits, we append its events to the parent's groups.
 *
 * The relcache-file-invalidated flag can just be a simple boolean,
 * since we only act on it at transaction commit; we don't care which
 * command of the transaction set it.
 *----------------
 */

/* fields common to both transactional and inplace invalidation */
#[repr(C)]
struct InvalidationInfo {
    /* Events emitted by current command */
    CurrentCmdInvalidMsgs: InvalidationMsgsGroup,

    /* init file must be invalidated? */
    RelcacheInitFileInval: bool,
}

/* subclass adding fields specific to transactional invalidation */
#[repr(C)]
struct TransInvalidationInfo {
    /* Base class */
    ii: InvalidationInfo,

    /* Events emitted by previous commands of this (sub)transaction */
    PriorCmdInvalidMsgs: InvalidationMsgsGroup,

    /* Back link to parent transaction's info */
    parent: *mut TransInvalidationInfo,

    /* Subtransaction nesting depth */
    my_level: c_int,
}

static mut transInvalInfo: *mut TransInvalidationInfo = null_mut();

static mut inplaceInvalInfo: *mut InvalidationInfo = null_mut();

/* GUC storage */
#[unsafe(no_mangle)]
pub static mut debug_discard_caches: c_int = 0;

/* the variable has the type utils/inval.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::debug_discard_caches,
            &raw mut debug_discard_caches,
        ];
    }
};

/*
 * Dynamically-registered callback functions.  Current implementation
 * assumes there won't be enough of these to justify a dynamically resizable
 * array; it'd be easy to improve that if needed.
 *
 * To avoid searching in CallSyscacheCallbacks, all callbacks for a given
 * syscache are linked into a list pointed to by syscache_callback_links[id].
 * The link values are syscache_callback_list[] index plus 1, or 0 for none.
 */

const MAX_SYSCACHE_CALLBACKS: c_int = 64;
const MAX_RELCACHE_CALLBACKS: c_int = 10;
const MAX_RELSYNC_CALLBACKS: c_int = 10;

/* the C's struct tag */
#[allow(clippy::upper_case_acronyms)]
#[repr(C)]
#[derive(Clone, Copy)]
struct SYSCACHECALLBACK {
    id: int16,   /* cache number */
    link: int16, /* next callback index+1 for same cache */
    function: SyscacheCallbackFunction,
    arg: Datum,
}

static mut syscache_callback_list: [SYSCACHECALLBACK; MAX_SYSCACHE_CALLBACKS as usize] =
    [SYSCACHECALLBACK {
        id: 0,
        link: 0,
        function: None,
        arg: 0,
    }; MAX_SYSCACHE_CALLBACKS as usize];

static mut syscache_callback_links: [int16; SysCacheSize as usize] = [0; SysCacheSize as usize];

static mut syscache_callback_count: c_int = 0;

/* the C's struct tag */
#[allow(clippy::upper_case_acronyms)]
#[repr(C)]
#[derive(Clone, Copy)]
struct RELCACHECALLBACK {
    function: RelcacheCallbackFunction,
    arg: Datum,
}

static mut relcache_callback_list: [RELCACHECALLBACK; MAX_RELCACHE_CALLBACKS as usize] =
    [RELCACHECALLBACK {
        function: None,
        arg: 0,
    }; MAX_RELCACHE_CALLBACKS as usize];

static mut relcache_callback_count: c_int = 0;

/* the C's struct tag */
#[allow(clippy::upper_case_acronyms)]
#[repr(C)]
#[derive(Clone, Copy)]
struct RELSYNCCALLBACK {
    function: RelSyncCallbackFunction,
    arg: Datum,
}

static mut relsync_callback_list: [RELSYNCCALLBACK; MAX_RELSYNC_CALLBACKS as usize] =
    [RELSYNCCALLBACK {
        function: None,
        arg: 0,
    }; MAX_RELSYNC_CALLBACKS as usize];

static mut relsync_callback_count: c_int = 0;

/* The C's layouts, from sizeof and offsetof on the C structs (arm64). */
const _: () = assert!(size_of::<InvalMessageArray>() == 16);
const _: () = assert!(offset_of!(InvalMessageArray, maxmsgs) == 8);
const _: () = assert!(size_of::<InvalidationMsgsGroup>() == 16);
const _: () = assert!(offset_of!(InvalidationMsgsGroup, nextmsg) == 8);
const _: () = assert!(size_of::<InvalidationInfo>() == 20);
const _: () = assert!(offset_of!(InvalidationInfo, RelcacheInitFileInval) == 16);
const _: () = assert!(size_of::<TransInvalidationInfo>() == 56);
const _: () = assert!(offset_of!(TransInvalidationInfo, PriorCmdInvalidMsgs) == 20);
const _: () = assert!(offset_of!(TransInvalidationInfo, parent) == 40);
const _: () = assert!(offset_of!(TransInvalidationInfo, my_level) == 48);
const _: () = assert!(size_of::<SYSCACHECALLBACK>() == 24);
const _: () = assert!(offset_of!(SYSCACHECALLBACK, link) == 2);
const _: () = assert!(offset_of!(SYSCACHECALLBACK, function) == 8);
const _: () = assert!(offset_of!(SYSCACHECALLBACK, arg) == 16);
const _: () = assert!(size_of::<RELCACHECALLBACK>() == 16);
const _: () = assert!(offset_of!(RELCACHECALLBACK, arg) == 8);
const _: () = assert!(size_of::<RELSYNCCALLBACK>() == 16);
const _: () = assert!(offset_of!(RELSYNCCALLBACK, arg) == 8);

/* ----------------------------------------------------------------
 *				Invalidation subgroup support functions
 * ----------------------------------------------------------------
 */

/*
 * AddInvalidationMessage
 *		Add an invalidation message to a (sub)group.
 *
 * The group must be the last active one, since we assume we can add to the
 * end of the relevant InvalMessageArray.
 *
 * subgroup must be CatCacheMsgs or RelCacheMsgs.
 */
unsafe fn AddInvalidationMessage(
    group: *mut InvalidationMsgsGroup,
    subgroup: c_int,
    msg: *const SharedInvalidationMessage,
) {
    let ima: *mut InvalMessageArray = &raw mut InvalMessageArrays[subgroup as usize];
    let nextindex: c_int = (*group).nextmsg[subgroup as usize];

    if nextindex >= (*ima).maxmsgs {
        if (*ima).msgs.is_null() {
            /* Create new storage array in TopTransactionContext */
            let reqsize: c_int = 32; /* arbitrary */

            /* int * size_t is computed in size_t */
            (*ima).msgs = MemoryContextAlloc(
                TopTransactionContext,
                (reqsize as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
            ) as *mut SharedInvalidationMessage;
            (*ima).maxmsgs = reqsize;
            Assert!(nextindex == 0);
        } else {
            /* Enlarge storage array */
            let reqsize: c_int = 2i32.wrapping_mul((*ima).maxmsgs);

            (*ima).msgs = repalloc(
                (*ima).msgs as *mut c_void,
                (reqsize as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
            ) as *mut SharedInvalidationMessage;
            (*ima).maxmsgs = reqsize;
        }
    }
    /* Okay, add message to current group */
    *(*ima).msgs.add(nextindex as usize) = *msg;
    (*group).nextmsg[subgroup as usize] += 1;
}

/*
 * Append one subgroup of invalidation messages to another, resetting
 * the source subgroup to empty.
 */
unsafe fn AppendInvalidationMessageSubGroup(
    dest: *mut InvalidationMsgsGroup,
    src: *mut InvalidationMsgsGroup,
    subgroup: c_int,
) {
    /* Messages must be adjacent in main array */
    Assert!((*dest).nextmsg[subgroup as usize] == (*src).firstmsg[subgroup as usize]);

    /* ... which makes this easy: */
    (*dest).nextmsg[subgroup as usize] = (*src).nextmsg[subgroup as usize];

    /*
     * This is handy for some callers and irrelevant for others.  But we do it
     * always, reasoning that it's bad to leave different groups pointing at
     * the same fragment of the message array.
     */
    SetSubGroupToFollow(src, dest, subgroup);
}

/*
 * Process a subgroup of invalidation messages.
 *
 * This is a macro that executes the given code fragment for each message in
 * a message subgroup.  The fragment should refer to the message as *msg.
 *
 * As in the C, the fragment is expanded in the caller, so that a `return`
 * in it returns from the caller.  The bounds are read once; the array's
 * address is read again for each message, as the C's expression is.
 */
macro_rules! ProcessMessageSubGroup {
    ($group:expr, $subgroup:expr, |$msg:ident| $codeFragment:block) => {{
        let mut _msgindex: c_int = (*$group).firstmsg[$subgroup as usize];
        let _endmsg: c_int = (*$group).nextmsg[$subgroup as usize];
        while _msgindex < _endmsg {
            let $msg: *mut SharedInvalidationMessage =
                InvalMessageArrays[$subgroup as usize].msgs.add(_msgindex as usize);
            $codeFragment
            _msgindex += 1;
        }
    }};
}

/*
 * Process a subgroup of invalidation messages as an array.
 *
 * As above, but the code fragment can handle an array of messages.
 * The fragment should refer to the messages as msgs[], with n entries.
 */
macro_rules! ProcessMessageSubGroupMulti {
    ($group:expr, $subgroup:expr, |$msgs:ident, $n:ident| $codeFragment:block) => {{
        let $n: c_int = NumMessagesInSubGroup($group, $subgroup);
        if $n > 0 {
            let $msgs: *mut SharedInvalidationMessage = InvalMessageArrays[$subgroup as usize]
                .msgs
                .add((*$group).firstmsg[$subgroup as usize] as usize);
            $codeFragment
        }
    }};
}

/* ----------------------------------------------------------------
 *				Invalidation group support functions
 *
 * These routines understand about the division of a logical invalidation
 * group into separate physical arrays for catcache and relcache entries.
 * ----------------------------------------------------------------
 */

/*
 * Add a catcache inval entry
 */
unsafe fn AddCatcacheInvalidationMessage(
    group: *mut InvalidationMsgsGroup,
    id: c_int,
    hashValue: uint32,
    dbId: Oid,
) {
    let mut msg = MaybeUninit::<SharedInvalidationMessage>::uninit();

    Assert!(id < c_char::MAX as c_int); /* CHAR_MAX */
    (*msg.as_mut_ptr()).cc.id = id as int8;
    (*msg.as_mut_ptr()).cc.dbId = dbId;
    (*msg.as_mut_ptr()).cc.hashValue = hashValue;

    /*
     * Define padding bytes in SharedInvalidationMessage structs to be
     * defined. Otherwise the sinvaladt.c ringbuffer, which is accessed by
     * multiple processes, will cause spurious valgrind warnings about
     * undefined memory being used. That's because valgrind remembers the
     * undefined bytes from the last local process's store, not realizing that
     * another process has written since, filling the previously uninitialized
     * bytes
     */
    VALGRIND_MAKE_MEM_DEFINED(msg.as_ptr(), size_of::<SharedInvalidationMessage>());

    AddInvalidationMessage(group, CatCacheMsgs, msg.as_ptr());
}

/*
 * Add a whole-catalog inval entry
 */
unsafe fn AddCatalogInvalidationMessage(group: *mut InvalidationMsgsGroup, dbId: Oid, catId: Oid) {
    let mut msg = MaybeUninit::<SharedInvalidationMessage>::uninit();

    (*msg.as_mut_ptr()).cat.id = SHAREDINVALCATALOG_ID as int8;
    (*msg.as_mut_ptr()).cat.dbId = dbId;
    (*msg.as_mut_ptr()).cat.catId = catId;
    /* check AddCatcacheInvalidationMessage() for an explanation */
    VALGRIND_MAKE_MEM_DEFINED(msg.as_ptr(), size_of::<SharedInvalidationMessage>());

    AddInvalidationMessage(group, CatCacheMsgs, msg.as_ptr());
}

/*
 * Add a relcache inval entry
 */
unsafe fn AddRelcacheInvalidationMessage(group: *mut InvalidationMsgsGroup, dbId: Oid, relId: Oid) {
    let mut msg = MaybeUninit::<SharedInvalidationMessage>::uninit();

    /*
     * Don't add a duplicate item. We assume dbId need not be checked because
     * it will never change. InvalidOid for relId means all relations so we
     * don't need to add individual ones when it is present.
     */
    ProcessMessageSubGroup!(group, RelCacheMsgs, |msg| {
        if (*msg).rc.id as c_int == SHAREDINVALRELCACHE_ID
            && ((*msg).rc.relId == relId || (*msg).rc.relId == InvalidOid)
        {
            return;
        }
    });

    /* OK, add the item */
    (*msg.as_mut_ptr()).rc.id = SHAREDINVALRELCACHE_ID as int8;
    (*msg.as_mut_ptr()).rc.dbId = dbId;
    (*msg.as_mut_ptr()).rc.relId = relId;
    /* check AddCatcacheInvalidationMessage() for an explanation */
    VALGRIND_MAKE_MEM_DEFINED(msg.as_ptr(), size_of::<SharedInvalidationMessage>());

    AddInvalidationMessage(group, RelCacheMsgs, msg.as_ptr());
}

/*
 * Add a relsync inval entry
 *
 * We put these into the relcache subgroup for simplicity. This message is the
 * same as AddRelcacheInvalidationMessage() except that it is for
 * RelationSyncCache maintained by decoding plugin pgoutput.
 */
unsafe fn AddRelsyncInvalidationMessage(group: *mut InvalidationMsgsGroup, dbId: Oid, relId: Oid) {
    let mut msg = MaybeUninit::<SharedInvalidationMessage>::uninit();

    /* Don't add a duplicate item. */
    ProcessMessageSubGroup!(group, RelCacheMsgs, |msg| {
        if (*msg).rs.id as c_int == SHAREDINVALRELSYNC_ID
            && ((*msg).rs.relid == relId || (*msg).rs.relid == InvalidOid)
        {
            return;
        }
    });

    /* OK, add the item */
    (*msg.as_mut_ptr()).rs.id = SHAREDINVALRELSYNC_ID as int8;
    (*msg.as_mut_ptr()).rs.dbId = dbId;
    (*msg.as_mut_ptr()).rs.relid = relId;
    /* check AddCatcacheInvalidationMessage() for an explanation */
    VALGRIND_MAKE_MEM_DEFINED(msg.as_ptr(), size_of::<SharedInvalidationMessage>());

    AddInvalidationMessage(group, RelCacheMsgs, msg.as_ptr());
}

/*
 * Add a snapshot inval entry
 *
 * We put these into the relcache subgroup for simplicity.
 */
unsafe fn AddSnapshotInvalidationMessage(group: *mut InvalidationMsgsGroup, dbId: Oid, relId: Oid) {
    let mut msg = MaybeUninit::<SharedInvalidationMessage>::uninit();

    /* Don't add a duplicate item */
    /* We assume dbId need not be checked because it will never change */
    ProcessMessageSubGroup!(group, RelCacheMsgs, |msg| {
        if (*msg).sn.id as c_int == SHAREDINVALSNAPSHOT_ID && (*msg).sn.relId == relId {
            return;
        }
    });

    /* OK, add the item */
    (*msg.as_mut_ptr()).sn.id = SHAREDINVALSNAPSHOT_ID as int8;
    (*msg.as_mut_ptr()).sn.dbId = dbId;
    (*msg.as_mut_ptr()).sn.relId = relId;
    /* check AddCatcacheInvalidationMessage() for an explanation */
    VALGRIND_MAKE_MEM_DEFINED(msg.as_ptr(), size_of::<SharedInvalidationMessage>());

    AddInvalidationMessage(group, RelCacheMsgs, msg.as_ptr());
}

/*
 * Append one group of invalidation messages to another, resetting
 * the source group to empty.
 */
unsafe fn AppendInvalidationMessages(
    dest: *mut InvalidationMsgsGroup,
    src: *mut InvalidationMsgsGroup,
) {
    AppendInvalidationMessageSubGroup(dest, src, CatCacheMsgs);
    AppendInvalidationMessageSubGroup(dest, src, RelCacheMsgs);
}

/*
 * Execute the given function for all the messages in an invalidation group.
 * The group is not altered.
 *
 * catcache entries are processed first, for reasons mentioned above.
 */
unsafe fn ProcessInvalidationMessages(
    group: *mut InvalidationMsgsGroup,
    func: unsafe extern "C" fn(msg: *mut SharedInvalidationMessage),
) {
    ProcessMessageSubGroup!(group, CatCacheMsgs, |msg| {
        func(msg);
    });
    ProcessMessageSubGroup!(group, RelCacheMsgs, |msg| {
        func(msg);
    });
}

/*
 * As above, but the function is able to process an array of messages
 * rather than just one at a time.
 */
unsafe fn ProcessInvalidationMessagesMulti(
    group: *mut InvalidationMsgsGroup,
    func: unsafe extern "C" fn(msgs: *const SharedInvalidationMessage, n: c_int),
) {
    ProcessMessageSubGroupMulti!(group, CatCacheMsgs, |msgs, n| {
        func(msgs, n);
    });
    ProcessMessageSubGroupMulti!(group, RelCacheMsgs, |msgs, n| {
        func(msgs, n);
    });
}

/* ----------------------------------------------------------------
 *					  private support functions
 * ----------------------------------------------------------------
 */

/*
 * RegisterCatcacheInvalidation
 *
 * Register an invalidation event for a catcache tuple entry.
 *
 * Passed by address to PrepareToInvalidateCacheTuple(), so it has the C ABI.
 */
unsafe extern "C" fn RegisterCatcacheInvalidation(
    cacheId: c_int,
    hashValue: uint32,
    dbId: Oid,
    context: *mut c_void,
) {
    let info: *mut InvalidationInfo = context as *mut InvalidationInfo;

    AddCatcacheInvalidationMessage(
        &raw mut (*info).CurrentCmdInvalidMsgs,
        cacheId,
        hashValue,
        dbId,
    );
}

/*
 * RegisterCatalogInvalidation
 *
 * Register an invalidation event for all catcache entries from a catalog.
 */
unsafe fn RegisterCatalogInvalidation(info: *mut InvalidationInfo, dbId: Oid, catId: Oid) {
    AddCatalogInvalidationMessage(&raw mut (*info).CurrentCmdInvalidMsgs, dbId, catId);
}

/*
 * RegisterRelcacheInvalidation
 *
 * As above, but register a relcache invalidation event.
 */
unsafe fn RegisterRelcacheInvalidation(info: *mut InvalidationInfo, dbId: Oid, relId: Oid) {
    AddRelcacheInvalidationMessage(&raw mut (*info).CurrentCmdInvalidMsgs, dbId, relId);

    /*
     * Most of the time, relcache invalidation is associated with system
     * catalog updates, but there are a few cases where it isn't.  Quick hack
     * to ensure that the next CommandCounterIncrement() will think that we
     * need to do CommandEndInvalidationMessages().
     */
    let _ = GetCurrentCommandId(true);

    /*
     * If the relation being invalidated is one of those cached in a relcache
     * init file, mark that we need to zap that file at commit. For simplicity
     * invalidations for a specific database always invalidate the shared file
     * as well.  Also zap when we are invalidating whole relcache.
     */
    if relId == InvalidOid || RelationIdIsInInitFile(relId) {
        (*info).RelcacheInitFileInval = true;
    }
}

/*
 * RegisterRelsyncInvalidation
 *
 * As above, but register a relsynccache invalidation event.
 */
unsafe fn RegisterRelsyncInvalidation(info: *mut InvalidationInfo, dbId: Oid, relId: Oid) {
    AddRelsyncInvalidationMessage(&raw mut (*info).CurrentCmdInvalidMsgs, dbId, relId);
}

/*
 * RegisterSnapshotInvalidation
 *
 * Register an invalidation event for MVCC scans against a given catalog.
 * Only needed for catalogs that don't have catcaches.
 */
unsafe fn RegisterSnapshotInvalidation(info: *mut InvalidationInfo, dbId: Oid, relId: Oid) {
    AddSnapshotInvalidationMessage(&raw mut (*info).CurrentCmdInvalidMsgs, dbId, relId);
}

/*
 * PrepareInvalidationState
 *		Initialize inval data for the current (sub)transaction.
 */
unsafe fn PrepareInvalidationState() -> *mut InvalidationInfo {
    pg_func!(PrepareInvalidationState);
    let myInfo: *mut TransInvalidationInfo;

    /* PrepareToInvalidateCacheTuple() needs relcache */
    AssertCouldGetRelation();
    /* Can't queue transactional message while collecting inplace messages. */
    Assert!(inplaceInvalInfo.is_null());

    if !transInvalInfo.is_null() && (*transInvalInfo).my_level == GetCurrentTransactionNestLevel() {
        return transInvalInfo as *mut InvalidationInfo;
    }

    myInfo = MemoryContextAllocZero(TopTransactionContext, size_of::<TransInvalidationInfo>())
        as *mut TransInvalidationInfo;
    (*myInfo).parent = transInvalInfo;
    (*myInfo).my_level = GetCurrentTransactionNestLevel();

    /* Now, do we have a previous stack entry? */
    if !transInvalInfo.is_null() {
        /* Yes; this one should be for a deeper nesting level. */
        Assert!((*myInfo).my_level > (*transInvalInfo).my_level);

        /*
         * The parent (sub)transaction must not have any current (i.e.,
         * not-yet-locally-processed) messages.  If it did, we'd have a
         * semantic problem: the new subtransaction presumably ought not be
         * able to see those events yet, but since the CommandCounter is
         * linear, that can't work once the subtransaction advances the
         * counter.  This is a convenient place to check for that, as well as
         * being important to keep management of the message arrays simple.
         */
        if NumMessagesInGroup(&raw const (*transInvalInfo).ii.CurrentCmdInvalidMsgs) != 0 {
            elog!(
                ERROR,
                "cannot start a subtransaction when there are unprocessed inval messages"
            );
        }

        /*
         * MemoryContextAllocZero set firstmsg = nextmsg = 0 in each group,
         * which is fine for the first (sub)transaction, but otherwise we need
         * to update them to follow whatever is already in the arrays.
         */
        SetGroupToFollow(
            &raw mut (*myInfo).PriorCmdInvalidMsgs,
            &raw const (*transInvalInfo).ii.CurrentCmdInvalidMsgs,
        );
        SetGroupToFollow(
            &raw mut (*myInfo).ii.CurrentCmdInvalidMsgs,
            &raw const (*myInfo).PriorCmdInvalidMsgs,
        );
    } else {
        /*
         * Here, we need only clear any array pointers left over from a prior
         * transaction.
         */
        InvalMessageArrays[CatCacheMsgs as usize].msgs = null_mut();
        InvalMessageArrays[CatCacheMsgs as usize].maxmsgs = 0;
        InvalMessageArrays[RelCacheMsgs as usize].msgs = null_mut();
        InvalMessageArrays[RelCacheMsgs as usize].maxmsgs = 0;
    }

    transInvalInfo = myInfo;
    myInfo as *mut InvalidationInfo
}

/*
 * PrepareInplaceInvalidationState
 *		Initialize inval data for an inplace update.
 *
 * See previous function for more background.
 */
unsafe fn PrepareInplaceInvalidationState() -> *mut InvalidationInfo {
    let myInfo: *mut InvalidationInfo;

    AssertCouldGetRelation();
    /* limit of one inplace update under assembly */
    Assert!(inplaceInvalInfo.is_null());

    /* gone after WAL insertion CritSection ends, so use current context */
    myInfo = palloc0_object::<InvalidationInfo>();

    /* Stash our messages past end of the transactional messages, if any. */
    if !transInvalInfo.is_null() {
        SetGroupToFollow(
            &raw mut (*myInfo).CurrentCmdInvalidMsgs,
            &raw const (*transInvalInfo).ii.CurrentCmdInvalidMsgs,
        );
    } else {
        InvalMessageArrays[CatCacheMsgs as usize].msgs = null_mut();
        InvalMessageArrays[CatCacheMsgs as usize].maxmsgs = 0;
        InvalMessageArrays[RelCacheMsgs as usize].msgs = null_mut();
        InvalMessageArrays[RelCacheMsgs as usize].maxmsgs = 0;
    }

    inplaceInvalInfo = myInfo;
    myInfo
}

/* ----------------------------------------------------------------
 *					  public functions
 * ----------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn InvalidateSystemCachesExtended(debug_discard: bool) {
    let mut i: c_int;

    InvalidateCatalogSnapshot();
    ResetCatalogCachesExt(debug_discard);
    RelationCacheInvalidate(debug_discard); /* gets smgr and relmap too */

    i = 0;
    while i < syscache_callback_count {
        let ccitem: *mut SYSCACHECALLBACK = &raw mut syscache_callback_list[i as usize];

        (*ccitem).function.unwrap_unchecked()((*ccitem).arg, (*ccitem).id as SysCacheIdentifier, 0);
        i += 1;
    }

    i = 0;
    while i < relcache_callback_count {
        let ccitem: *mut RELCACHECALLBACK = &raw mut relcache_callback_list[i as usize];

        (*ccitem).function.unwrap_unchecked()((*ccitem).arg, InvalidOid);
        i += 1;
    }

    i = 0;
    while i < relsync_callback_count {
        let ccitem: *mut RELSYNCCALLBACK = &raw mut relsync_callback_list[i as usize];

        (*ccitem).function.unwrap_unchecked()((*ccitem).arg, InvalidOid);
        i += 1;
    }
}

/*
 * LocalExecuteInvalidationMessage
 *
 * Process a single invalidation message (which could be of any type).
 * Only the local caches are flushed; this does not transmit the message
 * to other backends.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LocalExecuteInvalidationMessage(msg: *mut SharedInvalidationMessage) {
    pg_func!(LocalExecuteInvalidationMessage);
    if (*msg).id >= 0 {
        if (*msg).cc.dbId == MyDatabaseId || (*msg).cc.dbId == InvalidOid {
            InvalidateCatalogSnapshot();

            SysCacheInvalidate((*msg).cc.id as SysCacheIdentifier, (*msg).cc.hashValue);

            CallSyscacheCallbacks((*msg).cc.id as SysCacheIdentifier, (*msg).cc.hashValue);
        }
    } else if (*msg).id as c_int == SHAREDINVALCATALOG_ID {
        if (*msg).cat.dbId == MyDatabaseId || (*msg).cat.dbId == InvalidOid {
            InvalidateCatalogSnapshot();

            CatalogCacheFlushCatalog((*msg).cat.catId);

            /* CatalogCacheFlushCatalog calls CallSyscacheCallbacks as needed */
        }
    } else if (*msg).id as c_int == SHAREDINVALRELCACHE_ID {
        if (*msg).rc.dbId == MyDatabaseId || (*msg).rc.dbId == InvalidOid {
            let mut i: c_int;

            if (*msg).rc.relId == InvalidOid {
                RelationCacheInvalidate(false);
            } else {
                RelationCacheInvalidateEntry((*msg).rc.relId);
            }

            i = 0;
            while i < relcache_callback_count {
                let ccitem: *mut RELCACHECALLBACK = &raw mut relcache_callback_list[i as usize];

                (*ccitem).function.unwrap_unchecked()((*ccitem).arg, (*msg).rc.relId);
                i += 1;
            }
        }
    } else if (*msg).id as c_int == SHAREDINVALSMGR_ID {
        /*
         * We could have smgr entries for relations of other databases, so no
         * short-circuit test is possible here.
         */
        let mut rlocator = MaybeUninit::<RelFileLocatorBackend>::uninit();

        (*rlocator.as_mut_ptr()).locator = (*msg).sm.rlocator;
        (*rlocator.as_mut_ptr()).backend =
            (((*msg).sm.backend_hi as c_int) << 16) | (*msg).sm.backend_lo as c_int;
        smgrreleaserellocator(rlocator.assume_init());
    } else if (*msg).id as c_int == SHAREDINVALRELMAP_ID {
        /* We only care about our own database and shared catalogs */
        if (*msg).rm.dbId == InvalidOid {
            RelationMapInvalidate(true);
        } else if (*msg).rm.dbId == MyDatabaseId {
            RelationMapInvalidate(false);
        }
    } else if (*msg).id as c_int == SHAREDINVALSNAPSHOT_ID {
        /* We only care about our own database and shared catalogs */
        /* the C has two branches with the same body */
        #[allow(clippy::if_same_then_else)]
        if (*msg).sn.dbId == InvalidOid {
            InvalidateCatalogSnapshot();
        } else if (*msg).sn.dbId == MyDatabaseId {
            InvalidateCatalogSnapshot();
        }
    } else if (*msg).id as c_int == SHAREDINVALRELSYNC_ID {
        /* We only care about our own database */
        if (*msg).rs.dbId == MyDatabaseId {
            CallRelSyncCallbacks((*msg).rs.relid);
        }
    } else {
        elog!(FATAL, "unrecognized SI message ID: %d", (*msg).id as c_int);
    }
}

/*
 *		InvalidateSystemCaches
 *
 *		This blows away all tuples in the system catalog caches and
 *		all the cached relation descriptors and smgr cache entries.
 *		Relation descriptors that have positive refcounts are then rebuilt.
 *
 *		We call this when we see a shared-inval-queue overflow signal,
 *		since that tells us we've lost some shared-inval messages and hence
 *		don't know what needs to be invalidated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InvalidateSystemCaches() {
    InvalidateSystemCachesExtended(false);
}

/*
 * AcceptInvalidationMessages
 *		Read and process invalidation messages from the shared invalidation
 *		message queue.
 *
 * Note:
 *		This should be called as the first step in processing a transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AcceptInvalidationMessages() {
    if ASSERT_CHECKING {
        /* message handlers shall access catalogs only during transactions */
        if IsTransactionState() {
            AssertCouldGetRelation();
        }
    }

    ReceiveSharedInvalidMessages(
        Some(LocalExecuteInvalidationMessage),
        Some(InvalidateSystemCaches),
    );

    /*----------
     * Test code to force cache flushes anytime a flush could happen.
     *
     * This helps detect intermittent faults caused by code that reads a cache
     * entry and then performs an action that could invalidate the entry, but
     * rarely actually does so.  This can spot issues that would otherwise
     * only arise with badly timed concurrent DDL, for example.
     *
     * The default debug_discard_caches = 0 does no forced cache flushes.
     *
     * If used with CLOBBER_FREED_MEMORY,
     * debug_discard_caches = 1 (formerly known as CLOBBER_CACHE_ALWAYS)
     * provides a fairly thorough test that the system contains no cache-flush
     * hazards.  However, it also makes the system unbelievably slow --- the
     * regression tests take about 100 times longer than normal.
     *
     * If you're a glutton for punishment, try
     * debug_discard_caches = 3 (formerly known as CLOBBER_CACHE_RECURSIVELY).
     * This slows things by at least a factor of 10000, so I wouldn't suggest
     * trying to run the entire regression tests that way.  It's useful to try
     * a few simple tests, to make sure that cache reload isn't subject to
     * internal cache-flush hazards, but after you've done a few thousand
     * recursive reloads it's unlikely you'll learn more.
     *----------
     */
    #[cfg(DISCARD_CACHES_ENABLED)]
    {
        static mut recursion_depth: c_int = 0;

        if recursion_depth < debug_discard_caches {
            recursion_depth += 1;
            InvalidateSystemCachesExtended(true);
            recursion_depth -= 1;
        }
    }
}

/*
 * PostPrepare_Inval
 *		Clean up after successful PREPARE.
 *
 * Here, we want to act as though the transaction aborted, so that we will
 * undo any syscache changes it made, thereby bringing us into sync with the
 * outside world, which doesn't believe the transaction committed yet.
 *
 * If the prepared transaction is later aborted, there is nothing more to
 * do; if it commits, we will receive the consequent inval messages just
 * like everyone else.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostPrepare_Inval() {
    AtEOXact_Inval(false);
}

/*
 * xactGetCommittedInvalidationMessages() is called by
 * RecordTransactionCommit() to collect invalidation messages to add to the
 * commit record. This applies only to commit message types, never to
 * abort records. Must always run before AtEOXact_Inval(), since that
 * removes the data we need to see.
 *
 * Remember that this runs before we have officially committed, so we
 * must not do anything here to change what might occur *if* we should
 * fail between here and the actual commit.
 *
 * see also xact_redo_commit() and xact_desc_commit()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xactGetCommittedInvalidationMessages(
    msgs: *mut *mut SharedInvalidationMessage,
    RelcacheInitFileInval: *mut bool,
) -> c_int {
    let msgarray: *mut SharedInvalidationMessage;
    let nummsgs: c_int;
    let mut nmsgs: c_int;

    /* Quick exit if we haven't done anything with invalidation messages. */
    if transInvalInfo.is_null() {
        *RelcacheInitFileInval = false;
        *msgs = null_mut();
        return 0;
    }

    /* Must be at top of stack */
    Assert!((*transInvalInfo).my_level == 1 && (*transInvalInfo).parent.is_null());

    /*
     * Relcache init file invalidation requires processing both before and
     * after we send the SI messages.  However, we need not do anything unless
     * we committed.
     */
    *RelcacheInitFileInval = (*transInvalInfo).ii.RelcacheInitFileInval;

    /*
     * Collect all the pending messages into a single contiguous array of
     * invalidation messages, to simplify what needs to happen while building
     * the commit WAL message.  Maintain the order that they would be
     * processed in by AtEOXact_Inval(), to ensure emulated behaviour in redo
     * is as similar as possible to original.  We want the same bugs, if any,
     * not new ones.
     */
    nummsgs = NumMessagesInGroup(&raw const (*transInvalInfo).PriorCmdInvalidMsgs)
        + NumMessagesInGroup(&raw const (*transInvalInfo).ii.CurrentCmdInvalidMsgs);

    /* int * size_t is computed in size_t */
    msgarray = MemoryContextAlloc(
        CurTransactionContext,
        (nummsgs as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
    ) as *mut SharedInvalidationMessage;
    *msgs = msgarray;

    nmsgs = 0;
    ProcessMessageSubGroupMulti!(
        &raw mut (*transInvalInfo).PriorCmdInvalidMsgs,
        CatCacheMsgs,
        |msgs, n| {
            memcpy(
                msgarray.add(nmsgs as usize) as *mut c_void,
                msgs as *const c_void,
                (n as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
            );
            nmsgs += n;
        }
    );
    ProcessMessageSubGroupMulti!(
        &raw mut (*transInvalInfo).ii.CurrentCmdInvalidMsgs,
        CatCacheMsgs,
        |msgs, n| {
            memcpy(
                msgarray.add(nmsgs as usize) as *mut c_void,
                msgs as *const c_void,
                (n as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
            );
            nmsgs += n;
        }
    );
    ProcessMessageSubGroupMulti!(
        &raw mut (*transInvalInfo).PriorCmdInvalidMsgs,
        RelCacheMsgs,
        |msgs, n| {
            memcpy(
                msgarray.add(nmsgs as usize) as *mut c_void,
                msgs as *const c_void,
                (n as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
            );
            nmsgs += n;
        }
    );
    ProcessMessageSubGroupMulti!(
        &raw mut (*transInvalInfo).ii.CurrentCmdInvalidMsgs,
        RelCacheMsgs,
        |msgs, n| {
            memcpy(
                msgarray.add(nmsgs as usize) as *mut c_void,
                msgs as *const c_void,
                (n as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
            );
            nmsgs += n;
        }
    );
    Assert!(nmsgs == nummsgs);

    nmsgs
}

/*
 * inplaceGetInvalidationMessages() is called by the inplace update to collect
 * invalidation messages to add to its WAL record.  Like the previous
 * function, we might still fail.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inplaceGetInvalidationMessages(
    msgs: *mut *mut SharedInvalidationMessage,
    RelcacheInitFileInval: *mut bool,
) -> c_int {
    let msgarray: *mut SharedInvalidationMessage;
    let nummsgs: c_int;
    let mut nmsgs: c_int;

    /* Quick exit if we haven't done anything with invalidation messages. */
    if inplaceInvalInfo.is_null() {
        *RelcacheInitFileInval = false;
        *msgs = null_mut();
        return 0;
    }

    *RelcacheInitFileInval = (*inplaceInvalInfo).RelcacheInitFileInval;
    nummsgs = NumMessagesInGroup(&raw const (*inplaceInvalInfo).CurrentCmdInvalidMsgs);
    /* int * size_t is computed in size_t */
    msgarray = palloc((nummsgs as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()))
        as *mut SharedInvalidationMessage;
    *msgs = msgarray;

    nmsgs = 0;
    ProcessMessageSubGroupMulti!(
        &raw mut (*inplaceInvalInfo).CurrentCmdInvalidMsgs,
        CatCacheMsgs,
        |msgs, n| {
            memcpy(
                msgarray.add(nmsgs as usize) as *mut c_void,
                msgs as *const c_void,
                (n as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
            );
            nmsgs += n;
        }
    );
    ProcessMessageSubGroupMulti!(
        &raw mut (*inplaceInvalInfo).CurrentCmdInvalidMsgs,
        RelCacheMsgs,
        |msgs, n| {
            memcpy(
                msgarray.add(nmsgs as usize) as *mut c_void,
                msgs as *const c_void,
                (n as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()),
            );
            nmsgs += n;
        }
    );
    Assert!(nmsgs == nummsgs);

    nmsgs
}

/*
 * ProcessCommittedInvalidationMessages is executed by xact_redo_commit() or
 * standby_redo() to process invalidation messages. Currently that happens
 * only at end-of-xact.
 *
 * Relcache init file invalidation requires processing both
 * before and after we send the SI messages. See AtEOXact_Inval()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessCommittedInvalidationMessages(
    msgs: *mut SharedInvalidationMessage,
    nmsgs: c_int,
    RelcacheInitFileInval: bool,
    dbid: Oid,
    tsid: Oid,
) {
    pg_func!(ProcessCommittedInvalidationMessages);
    if nmsgs <= 0 {
        return;
    }

    elog!(
        DEBUG4,
        "replaying commit with %d messages%s",
        nmsgs,
        if RelcacheInitFileInval {
            c" and relcache file invalidation".as_ptr()
        } else {
            c"".as_ptr()
        }
    );

    if RelcacheInitFileInval {
        elog!(DEBUG4, "removing relcache init files for database %u", dbid);

        /*
         * RelationCacheInitFilePreInvalidate, when the invalidation message
         * is for a specific database, requires DatabasePath to be set, but we
         * should not use SetDatabasePath during recovery, since it is
         * intended to be used only once by normal backends.  Hence, a quick
         * hack: set DatabasePath directly then unset after use.
         */
        if OidIsValid(dbid) {
            DatabasePath = GetDatabasePath(dbid, tsid);
        }

        RelationCacheInitFilePreInvalidate();

        if OidIsValid(dbid) {
            pfree(DatabasePath as *mut c_void);
            DatabasePath = null_mut();
        }
    }

    SendSharedInvalidMessages(msgs, nmsgs);

    if RelcacheInitFileInval {
        RelationCacheInitFilePostInvalidate();
    }
}

/*
 * AtEOXact_Inval
 *		Process queued-up invalidation messages at end of main transaction.
 *
 * If isCommit, we must send out the messages in our PriorCmdInvalidMsgs list
 * to the shared invalidation message queue.  Note that these will be read
 * not only by other backends, but also by our own backend at the next
 * transaction start (via AcceptInvalidationMessages).  This means that
 * we can skip immediate local processing of anything that's still in
 * CurrentCmdInvalidMsgs, and just send that list out too.
 *
 * If not isCommit, we are aborting, and must locally process the messages
 * in PriorCmdInvalidMsgs.  No messages need be sent to other backends,
 * since they'll not have seen our changed tuples anyway.  We can forget
 * about CurrentCmdInvalidMsgs too, since those changes haven't touched
 * the caches yet.
 *
 * In any case, reset our state to empty.  We need not physically
 * free memory here, since TopTransactionContext is about to be emptied
 * anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_Inval(isCommit: bool) {
    inplaceInvalInfo = null_mut();

    /* Quick exit if no transactional messages */
    if transInvalInfo.is_null() {
        return;
    }

    /* Must be at top of stack */
    Assert!((*transInvalInfo).my_level == 1 && (*transInvalInfo).parent.is_null());

    INJECTION_POINT(c"transaction-end-process-inval".as_ptr(), null_mut());

    if isCommit {
        /*
         * Relcache init file invalidation requires processing both before and
         * after we send the SI messages.  However, we need not do anything
         * unless we committed.
         */
        if (*transInvalInfo).ii.RelcacheInitFileInval {
            RelationCacheInitFilePreInvalidate();
        }

        AppendInvalidationMessages(
            &raw mut (*transInvalInfo).PriorCmdInvalidMsgs,
            &raw mut (*transInvalInfo).ii.CurrentCmdInvalidMsgs,
        );

        ProcessInvalidationMessagesMulti(
            &raw mut (*transInvalInfo).PriorCmdInvalidMsgs,
            SendSharedInvalidMessages,
        );

        if (*transInvalInfo).ii.RelcacheInitFileInval {
            RelationCacheInitFilePostInvalidate();
        }
    } else {
        ProcessInvalidationMessages(
            &raw mut (*transInvalInfo).PriorCmdInvalidMsgs,
            LocalExecuteInvalidationMessage,
        );
    }

    /* Need not free anything explicitly */
    transInvalInfo = null_mut();
}

/*
 * PreInplace_Inval
 *		Process queued-up invalidation before inplace update critical section.
 *
 * Tasks belong here if they are safe even if the inplace update does not
 * complete.  Currently, this just unlinks a cache file, which can fail.  The
 * sum of this and AtInplace_Inval() mirrors AtEOXact_Inval(isCommit=true).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PreInplace_Inval() {
    Assert!(read_volatile(&raw const CritSectionCount) == 0);

    if !inplaceInvalInfo.is_null() && (*inplaceInvalInfo).RelcacheInitFileInval {
        RelationCacheInitFilePreInvalidate();
    }
}

/*
 * AtInplace_Inval
 *		Process queued-up invalidations after inplace update buffer mutation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtInplace_Inval() {
    Assert!(read_volatile(&raw const CritSectionCount) > 0);

    if inplaceInvalInfo.is_null() {
        return;
    }

    ProcessInvalidationMessagesMulti(
        &raw mut (*inplaceInvalInfo).CurrentCmdInvalidMsgs,
        SendSharedInvalidMessages,
    );

    if (*inplaceInvalInfo).RelcacheInitFileInval {
        RelationCacheInitFilePostInvalidate();
    }

    inplaceInvalInfo = null_mut();
}

/*
 * ForgetInplace_Inval
 *		Alternative to PreInplace_Inval()+AtInplace_Inval(): discard queued-up
 *		invalidations.  This lets inplace update enumerate invalidations
 *		optimistically, before locking the buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ForgetInplace_Inval() {
    inplaceInvalInfo = null_mut();
}

/*
 * AtEOSubXact_Inval
 *		Process queued-up invalidation messages at end of subtransaction.
 *
 * If isCommit, process CurrentCmdInvalidMsgs if any (there probably aren't),
 * and then attach both CurrentCmdInvalidMsgs and PriorCmdInvalidMsgs to the
 * parent's PriorCmdInvalidMsgs list.
 *
 * If not isCommit, we are aborting, and must locally process the messages
 * in PriorCmdInvalidMsgs.  No messages need be sent to other backends.
 * We can forget about CurrentCmdInvalidMsgs too, since those changes haven't
 * touched the caches yet.
 *
 * In any case, pop the transaction stack.  We need not physically free memory
 * here, since CurTransactionContext is about to be emptied anyway
 * (if aborting).  Beware of the possibility of aborting the same nesting
 * level twice, though.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_Inval(isCommit: bool) {
    let my_level: c_int;
    let myInfo: *mut TransInvalidationInfo;

    /*
     * Successful inplace update must clear this, but we clear it on abort.
     * Inplace updates allocate this in CurrentMemoryContext, which has
     * lifespan <= subtransaction lifespan.  Hence, don't free it explicitly.
     */
    if isCommit {
        Assert!(inplaceInvalInfo.is_null());
    } else {
        inplaceInvalInfo = null_mut();
    }

    /* Quick exit if no transactional messages. */
    myInfo = transInvalInfo;
    if myInfo.is_null() {
        return;
    }

    /* Also bail out quickly if messages are not for this level. */
    my_level = GetCurrentTransactionNestLevel();
    if (*myInfo).my_level != my_level {
        Assert!((*myInfo).my_level < my_level);
        return;
    }

    if isCommit {
        /* If CurrentCmdInvalidMsgs still has anything, fix it */
        CommandEndInvalidationMessages();

        /*
         * We create invalidation stack entries lazily, so the parent might
         * not have one.  Instead of creating one, moving all the data over,
         * and then freeing our own, we can just adjust the level of our own
         * entry.
         */
        if (*myInfo).parent.is_null() || (*(*myInfo).parent).my_level < my_level - 1 {
            (*myInfo).my_level -= 1;
            return;
        }

        /*
         * Pass up my inval messages to parent.  Notice that we stick them in
         * PriorCmdInvalidMsgs, not CurrentCmdInvalidMsgs, since they've
         * already been locally processed.  (This would trigger the Assert in
         * AppendInvalidationMessageSubGroup if the parent's
         * CurrentCmdInvalidMsgs isn't empty; but we already checked that in
         * PrepareInvalidationState.)
         */
        AppendInvalidationMessages(
            &raw mut (*(*myInfo).parent).PriorCmdInvalidMsgs,
            &raw mut (*myInfo).PriorCmdInvalidMsgs,
        );

        /* Must readjust parent's CurrentCmdInvalidMsgs indexes now */
        SetGroupToFollow(
            &raw mut (*(*myInfo).parent).ii.CurrentCmdInvalidMsgs,
            &raw const (*(*myInfo).parent).PriorCmdInvalidMsgs,
        );

        /* Pending relcache inval becomes parent's problem too */
        if (*myInfo).ii.RelcacheInitFileInval {
            (*(*myInfo).parent).ii.RelcacheInitFileInval = true;
        }

        /* Pop the transaction state stack */
        transInvalInfo = (*myInfo).parent;

        /* Need not free anything else explicitly */
        pfree(myInfo as *mut c_void);
    } else {
        ProcessInvalidationMessages(
            &raw mut (*myInfo).PriorCmdInvalidMsgs,
            LocalExecuteInvalidationMessage,
        );

        /* Pop the transaction state stack */
        transInvalInfo = (*myInfo).parent;

        /* Need not free anything else explicitly */
        pfree(myInfo as *mut c_void);
    }
}

/*
 * CommandEndInvalidationMessages
 *		Process queued-up invalidation messages at end of one command
 *		in a transaction.
 *
 * Here, we send no messages to the shared queue, since we don't know yet if
 * we will commit.  We do need to locally process the CurrentCmdInvalidMsgs
 * list, so as to flush our caches of any entries we have outdated in the
 * current command.  We then move the current-cmd list over to become part
 * of the prior-cmds list.
 *
 * Note:
 *		This should be called during CommandCounterIncrement(),
 *		after we have advanced the command ID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CommandEndInvalidationMessages() {
    /*
     * You might think this shouldn't be called outside any transaction, but
     * bootstrap does it, and also ABORT issued when not in a transaction. So
     * just quietly return if no state to work on.
     */
    if transInvalInfo.is_null() {
        return;
    }

    ProcessInvalidationMessages(
        &raw mut (*transInvalInfo).ii.CurrentCmdInvalidMsgs,
        LocalExecuteInvalidationMessage,
    );

    /* WAL Log per-command invalidation messages for logical decoding */
    if XLogLogicalInfoActive() {
        LogLogicalInvalidations();
    }

    AppendInvalidationMessages(
        &raw mut (*transInvalInfo).PriorCmdInvalidMsgs,
        &raw mut (*transInvalInfo).ii.CurrentCmdInvalidMsgs,
    );
}

/*
 * CacheInvalidateHeapTupleCommon
 *		Common logic for end-of-command and inplace variants.
 */
unsafe fn CacheInvalidateHeapTupleCommon(
    relation: Relation,
    tuple: HeapTuple,
    newtuple: HeapTuple,
    prepare_callback: unsafe fn() -> *mut InvalidationInfo,
) {
    let info: *mut InvalidationInfo;
    let tupleRelId: Oid;
    let mut databaseId: Oid;
    let relationId: Oid;

    /* PrepareToInvalidateCacheTuple() needs relcache */
    AssertCouldGetRelation();

    /* Do nothing during bootstrap */
    if IsBootstrapProcessingMode() {
        return;
    }

    /*
     * We only need to worry about invalidation for tuples that are in system
     * catalogs; user-relation tuples are never in catcaches and can't affect
     * the relcache either.
     */
    if !IsCatalogRelation(relation) {
        return;
    }

    /*
     * IsCatalogRelation() will return true for TOAST tables of system
     * catalogs, but we don't care about those, either.
     */
    if IsToastRelation(relation) {
        return;
    }

    /* Allocate any required resources. */
    info = prepare_callback();

    /*
     * First let the catcache do its thing
     */
    tupleRelId = RelationGetRelid(relation);
    if RelationInvalidatesSnapshotsOnly(tupleRelId) {
        databaseId = if IsSharedRelation(tupleRelId) {
            InvalidOid
        } else {
            MyDatabaseId
        };
        RegisterSnapshotInvalidation(info, databaseId, tupleRelId);
    } else {
        PrepareToInvalidateCacheTuple(
            relation,
            tuple,
            newtuple,
            Some(RegisterCatcacheInvalidation),
            info as *mut c_void,
        );
    }

    /*
     * Now, is this tuple one of the primary definers of a relcache entry? See
     * comments in file header for deeper explanation.
     *
     * Note we ignore newtuple here; we assume an update cannot move a tuple
     * from being part of one relcache entry to being part of another.
     */
    if tupleRelId == RelationRelationId as Oid {
        let classtup: Form_pg_class = GETSTRUCT(tuple) as Form_pg_class;

        relationId = (*classtup).oid;
        if (*classtup).relisshared {
            databaseId = InvalidOid;
        } else {
            databaseId = MyDatabaseId;
        }
    } else if tupleRelId == AttributeRelationId as Oid {
        let atttup: Form_pg_attribute = GETSTRUCT(tuple) as Form_pg_attribute;

        relationId = (*atttup).attrelid;

        /*
         * KLUGE ALERT: we always send the relcache event with MyDatabaseId,
         * even if the rel in question is shared (which we can't easily tell).
         * This essentially means that only backends in this same database
         * will react to the relcache flush request.  This is in fact
         * appropriate, since only those backends could see our pg_attribute
         * change anyway.  It looks a bit ugly though.  (In practice, shared
         * relations can't have schema changes after bootstrap, so we should
         * never come here for a shared rel anyway.)
         */
        databaseId = MyDatabaseId;
    } else if tupleRelId == IndexRelationId as Oid {
        let indextup: Form_pg_index = GETSTRUCT(tuple) as Form_pg_index;

        /*
         * When a pg_index row is updated, we should send out a relcache inval
         * for the index relation.  As above, we don't know the shared status
         * of the index, but in practice it doesn't matter since indexes of
         * shared catalogs can't have such updates.
         */
        relationId = (*indextup).indexrelid;
        databaseId = MyDatabaseId;
    } else if tupleRelId == ConstraintRelationId as Oid {
        let constrtup: Form_pg_constraint = GETSTRUCT(tuple) as Form_pg_constraint;

        /*
         * Foreign keys are part of relcache entries, too, so send out an
         * inval for the table that the FK applies to.
         */
        if (*constrtup).contype == CONSTRAINT_FOREIGN as c_char && OidIsValid((*constrtup).conrelid)
        {
            relationId = (*constrtup).conrelid;
            databaseId = MyDatabaseId;
        } else {
            return;
        }
    } else {
        return;
    }

    /*
     * Yes.  We need to register a relcache invalidation event.
     */
    RegisterRelcacheInvalidation(info, databaseId, relationId);
}

/*
 * CacheInvalidateHeapTuple
 *		Register the given tuple for invalidation at end of command
 *		(ie, current command is creating or outdating this tuple) and end of
 *		transaction.  Also, detect whether a relcache invalidation is implied.
 *
 * For an insert or delete, tuple is the target tuple and newtuple is NULL.
 * For an update, we are called just once, with tuple being the old tuple
 * version and newtuple the new version.  This allows avoidance of duplicate
 * effort during an update.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateHeapTuple(
    relation: Relation,
    tuple: HeapTuple,
    newtuple: HeapTuple,
) {
    CacheInvalidateHeapTupleCommon(relation, tuple, newtuple, PrepareInvalidationState);
}

/*
 * CacheInvalidateHeapTupleInplace
 *		Register the given tuple for nontransactional invalidation pertaining
 *		to an inplace update.  Also, detect whether a relcache invalidation is
 *		implied.
 *
 * Like CacheInvalidateHeapTuple(), but for inplace updates.
 *
 * Just before and just after the inplace update, the tuple's cache keys must
 * match those in key_equivalent_tuple.  Cache keys consist of catcache lookup
 * key columns and columns referencing pg_class.oid values,
 * e.g. pg_constraint.conrelid, which would trigger relcache inval.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateHeapTupleInplace(
    relation: Relation,
    key_equivalent_tuple: HeapTuple,
) {
    CacheInvalidateHeapTupleCommon(
        relation,
        key_equivalent_tuple,
        null_mut(),
        PrepareInplaceInvalidationState,
    );
}

/*
 * CacheInvalidateCatalog
 *		Register invalidation of the whole content of a system catalog.
 *
 * This is normally used in VACUUM FULL/CLUSTER, where we haven't so much
 * changed any tuples as moved them around.  Some uses of catcache entries
 * expect their TIDs to be correct, so we have to blow away the entries.
 *
 * Note: we expect caller to verify that the rel actually is a system
 * catalog.  If it isn't, no great harm is done, just a wasted sinval message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateCatalog(catalogId: Oid) {
    let databaseId: Oid;

    if IsSharedRelation(catalogId) {
        databaseId = InvalidOid;
    } else {
        databaseId = MyDatabaseId;
    }

    RegisterCatalogInvalidation(PrepareInvalidationState(), databaseId, catalogId);
}

/*
 * CacheInvalidateRelcache
 *		Register invalidation of the specified relation's relcache entry
 *		at end of command.
 *
 * This is used in places that need to force relcache rebuild but aren't
 * changing any of the tuples recognized as contributors to the relcache
 * entry by CacheInvalidateHeapTuple.  (An example is dropping an index.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateRelcache(relation: Relation) {
    let databaseId: Oid;
    let relationId: Oid;

    relationId = RelationGetRelid(relation);
    if (*(*relation).rd_rel).relisshared {
        databaseId = InvalidOid;
    } else {
        databaseId = MyDatabaseId;
    }

    RegisterRelcacheInvalidation(PrepareInvalidationState(), databaseId, relationId);
}

/*
 * CacheInvalidateRelcacheAll
 *		Register invalidation of the whole relcache at the end of command.
 *
 * This is used by alter publication as changes in publications may affect
 * large number of tables.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateRelcacheAll() {
    RegisterRelcacheInvalidation(PrepareInvalidationState(), InvalidOid, InvalidOid);
}

/*
 * CacheInvalidateRelcacheByTuple
 *		As above, but relation is identified by passing its pg_class tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateRelcacheByTuple(classTuple: HeapTuple) {
    let classtup: Form_pg_class = GETSTRUCT(classTuple) as Form_pg_class;
    let databaseId: Oid;
    let relationId: Oid;

    relationId = (*classtup).oid;
    if (*classtup).relisshared {
        databaseId = InvalidOid;
    } else {
        databaseId = MyDatabaseId;
    }
    RegisterRelcacheInvalidation(PrepareInvalidationState(), databaseId, relationId);
}

/*
 * CacheInvalidateRelcacheByRelid
 *		As above, but relation is identified by passing its OID.
 *		This is the least efficient of the three options; use one of
 *		the above routines if you have a Relation or pg_class tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateRelcacheByRelid(relid: Oid) {
    pg_func!(CacheInvalidateRelcacheByRelid);
    let tup: HeapTuple;

    tup = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    CacheInvalidateRelcacheByTuple(tup);
    ReleaseSysCache(tup);
}

/*
 * CacheInvalidateRelSync
 *		Register invalidation of the cache in logical decoding output plugin
 *		for a database.
 *
 * This type of invalidation message is used for the specific purpose of output
 * plugins. Processes which do not decode WALs would do nothing even when it
 * receives the message.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateRelSync(relid: Oid) {
    RegisterRelsyncInvalidation(PrepareInvalidationState(), MyDatabaseId, relid);
}

/*
 * CacheInvalidateRelSyncAll
 *		Register invalidation of the whole cache in logical decoding output
 *		plugin.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateRelSyncAll() {
    CacheInvalidateRelSync(InvalidOid);
}

/*
 * CacheInvalidateSmgr
 *		Register invalidation of smgr references to a physical relation.
 *
 * Sending this type of invalidation msg forces other backends to close open
 * smgr entries for the rel.  This should be done to flush dangling open-file
 * references when the physical rel is being dropped or truncated.  Because
 * these are nontransactional (i.e., not-rollback-able) operations, we just
 * send the inval message immediately without any queuing.
 *
 * Note: in most cases there will have been a relcache flush issued against
 * the rel at the logical level.  We need a separate smgr-level flush because
 * it is possible for backends to have open smgr entries for rels they don't
 * have a relcache entry for, e.g. because the only thing they ever did with
 * the rel is write out dirty shared buffers.
 *
 * Note: because these messages are nontransactional, they won't be captured
 * in commit/abort WAL entries.  Instead, calls to CacheInvalidateSmgr()
 * should happen in low-level smgr.c routines, which are executed while
 * replaying WAL as well as when creating it.
 *
 * Note: In order to avoid bloating SharedInvalidationMessage, we store only
 * three bytes of the ProcNumber using what would otherwise be padding space.
 * Thus, the maximum possible ProcNumber is 2^23-1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateSmgr(rlocator: RelFileLocatorBackend) {
    let mut msg = MaybeUninit::<SharedInvalidationMessage>::uninit();

    /* verify optimization stated above stays valid */
    const _: () = assert!(
        MAX_BACKENDS_BITS <= 23,
        "MAX_BACKENDS_BITS is too big for inval.c"
    );

    (*msg.as_mut_ptr()).sm.id = SHAREDINVALSMGR_ID as int8;
    (*msg.as_mut_ptr()).sm.backend_hi = (rlocator.backend >> 16) as int8;
    (*msg.as_mut_ptr()).sm.backend_lo = (rlocator.backend & 0xffff) as uint16;
    (*msg.as_mut_ptr()).sm.rlocator = rlocator.locator;
    /* check AddCatcacheInvalidationMessage() for an explanation */
    VALGRIND_MAKE_MEM_DEFINED(msg.as_ptr(), size_of::<SharedInvalidationMessage>());

    SendSharedInvalidMessages(msg.as_ptr(), 1);
}

/*
 * CacheInvalidateRelmap
 *		Register invalidation of the relation mapping for a database,
 *		or for the shared catalogs if databaseId is zero.
 *
 * Sending this type of invalidation msg forces other backends to re-read
 * the indicated relation mapping file.  It is also necessary to send a
 * relcache inval for the specific relations whose mapping has been altered,
 * else the relcache won't get updated with the new filenode data.
 *
 * Note: because these messages are nontransactional, they won't be captured
 * in commit/abort WAL entries.  Instead, calls to CacheInvalidateRelmap()
 * should happen in low-level relmapper.c routines, which are executed while
 * replaying WAL as well as when creating it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheInvalidateRelmap(databaseId: Oid) {
    let mut msg = MaybeUninit::<SharedInvalidationMessage>::uninit();

    (*msg.as_mut_ptr()).rm.id = SHAREDINVALRELMAP_ID as int8;
    (*msg.as_mut_ptr()).rm.dbId = databaseId;
    /* check AddCatcacheInvalidationMessage() for an explanation */
    VALGRIND_MAKE_MEM_DEFINED(msg.as_ptr(), size_of::<SharedInvalidationMessage>());

    SendSharedInvalidMessages(msg.as_ptr(), 1);
}

/*
 * CacheRegisterSyscacheCallback
 *		Register the specified function to be called for all future
 *		invalidation events in the specified cache.  The cache ID and the
 *		hash value of the tuple being invalidated will be passed to the
 *		function.
 *
 * NOTE: Hash value zero will be passed if a cache reset request is received.
 * In this case the called routines should flush all cached state.
 * Yes, there's a possibility of a false match to zero, but it doesn't seem
 * worth troubling over, especially since most of the current callees just
 * flush all cached state anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheRegisterSyscacheCallback(
    cacheid: SysCacheIdentifier,
    func: SyscacheCallbackFunction,
    arg: Datum,
) {
    pg_func!(CacheRegisterSyscacheCallback);
    if cacheid < 0 || cacheid >= SysCacheSize {
        elog!(FATAL, "invalid cache ID: %d", cacheid);
    }
    if syscache_callback_count >= MAX_SYSCACHE_CALLBACKS {
        elog!(FATAL, "out of syscache_callback_list slots");
    }

    if syscache_callback_links[cacheid as usize] == 0 {
        /* first callback for this cache */
        syscache_callback_links[cacheid as usize] = (syscache_callback_count + 1) as int16;
    } else {
        /* add to end of chain, so that older callbacks are called first */
        let mut i: c_int = syscache_callback_links[cacheid as usize] as c_int - 1;

        while syscache_callback_list[i as usize].link > 0 {
            i = syscache_callback_list[i as usize].link as c_int - 1;
        }
        syscache_callback_list[i as usize].link = (syscache_callback_count + 1) as int16;
    }

    syscache_callback_list[syscache_callback_count as usize].id = cacheid as int16;
    syscache_callback_list[syscache_callback_count as usize].link = 0;
    syscache_callback_list[syscache_callback_count as usize].function = func;
    syscache_callback_list[syscache_callback_count as usize].arg = arg;

    syscache_callback_count += 1;
}

/*
 * CacheRegisterRelcacheCallback
 *		Register the specified function to be called for all future
 *		relcache invalidation events.  The OID of the relation being
 *		invalidated will be passed to the function.
 *
 * NOTE: InvalidOid will be passed if a cache reset request is received.
 * In this case the called routines should flush all cached state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheRegisterRelcacheCallback(func: RelcacheCallbackFunction, arg: Datum) {
    pg_func!(CacheRegisterRelcacheCallback);
    if relcache_callback_count >= MAX_RELCACHE_CALLBACKS {
        elog!(FATAL, "out of relcache_callback_list slots");
    }

    relcache_callback_list[relcache_callback_count as usize].function = func;
    relcache_callback_list[relcache_callback_count as usize].arg = arg;

    relcache_callback_count += 1;
}

/*
 * CacheRegisterRelSyncCallback
 *		Register the specified function to be called for all future
 *		relsynccache invalidation events.
 *
 * This function is intended to be call from the logical decoding output
 * plugins.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CacheRegisterRelSyncCallback(func: RelSyncCallbackFunction, arg: Datum) {
    pg_func!(CacheRegisterRelSyncCallback);
    if relsync_callback_count >= MAX_RELSYNC_CALLBACKS {
        elog!(FATAL, "out of relsync_callback_list slots");
    }

    relsync_callback_list[relsync_callback_count as usize].function = func;
    relsync_callback_list[relsync_callback_count as usize].arg = arg;

    relsync_callback_count += 1;
}

/*
 * CallSyscacheCallbacks
 *
 * This is exported so that CatalogCacheFlushCatalog can call it, saving
 * this module from knowing which catcache IDs correspond to which catalogs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CallSyscacheCallbacks(cacheid: SysCacheIdentifier, hashvalue: uint32) {
    pg_func!(CallSyscacheCallbacks);
    let mut i: c_int;

    if cacheid < 0 || cacheid >= SysCacheSize {
        elog!(ERROR, "invalid cache ID: %d", cacheid);
    }

    i = syscache_callback_links[cacheid as usize] as c_int - 1;
    while i >= 0 {
        let ccitem: *mut SYSCACHECALLBACK = &raw mut syscache_callback_list[i as usize];

        Assert!((*ccitem).id as c_int == cacheid);
        (*ccitem).function.unwrap_unchecked()((*ccitem).arg, cacheid, hashvalue);
        i = (*ccitem).link as c_int - 1;
    }
}

/*
 * CallSyscacheCallbacks
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CallRelSyncCallbacks(relid: Oid) {
    let mut i: c_int = 0;
    while i < relsync_callback_count {
        let ccitem: *mut RELSYNCCALLBACK = &raw mut relsync_callback_list[i as usize];

        (*ccitem).function.unwrap_unchecked()((*ccitem).arg, relid);
        i += 1;
    }
}

/*
 * LogLogicalInvalidations
 *
 * Emit WAL for invalidations caused by the current command.
 *
 * This is currently only used for logging invalidations at the command end
 * or at commit time if any invalidations are pending.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogLogicalInvalidations() {
    let mut xlrec = MaybeUninit::<xl_xact_invals>::uninit();
    let group: *mut InvalidationMsgsGroup;
    let nmsgs: c_int;

    /* Quick exit if we haven't done anything with invalidation messages. */
    if transInvalInfo.is_null() {
        return;
    }

    group = &raw mut (*transInvalInfo).ii.CurrentCmdInvalidMsgs;
    nmsgs = NumMessagesInGroup(group);

    if nmsgs > 0 {
        /* prepare record */
        memset(xlrec.as_mut_ptr() as *mut c_void, 0, MinSizeOfXactInvals);
        (*xlrec.as_mut_ptr()).nmsgs = nmsgs;

        /* perform insertion */
        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            MinSizeOfXactInvals as uint32,
        );
        ProcessMessageSubGroupMulti!(group, CatCacheMsgs, |msgs, n| {
            XLogRegisterData(
                msgs as *const c_void,
                (n as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()) as uint32,
            );
        });
        ProcessMessageSubGroupMulti!(group, RelCacheMsgs, |msgs, n| {
            XLogRegisterData(
                msgs as *const c_void,
                (n as Size).wrapping_mul(size_of::<SharedInvalidationMessage>()) as uint32,
            );
        });
        XLogInsert(RM_XACT_ID as RmgrId, XLOG_XACT_INVALIDATIONS as uint8);
    }
}
