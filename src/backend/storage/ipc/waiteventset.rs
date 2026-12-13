/*-------------------------------------------------------------------------
 *
 * waiteventset.rs
 *	  ppoll()/pselect() like abstraction
 *
 * WaitEvents are an abstraction for waiting for one or more events at a time.
 * The waiting can be done in a race free fashion, similar ppoll() or
 * pselect() (as opposed to plain poll()/select()).
 *
 * You can wait for:
 * - a latch being set from another process or from signal handler in the same
 *   process (WL_LATCH_SET)
 * - data to become readable or writeable on a socket (WL_SOCKET_*)
 * - postmaster death (WL_POSTMASTER_DEATH or WL_EXIT_ON_PM_DEATH)
 * - timeout (WL_TIMEOUT)
 *
 * Implementation
 * --------------
 *
 * The poll() implementation uses the so-called self-pipe trick to overcome the
 * race condition involved with poll() and setting a global flag in the signal
 * handler. When a latch is set and the current process is waiting for it, the
 * signal handler wakes up the poll() in WaitLatch by writing a byte to a pipe.
 * A signal by itself doesn't interrupt poll() on all platforms, and even on
 * platforms where it does, a signal that arrives just before the poll() call
 * does not prevent poll() from entering sleep. An incoming byte on a pipe
 * however reliably interrupts the sleep, and causes poll() to return
 * immediately even if the signal arrives before poll() begins.
 *
 * The epoll() implementation overcomes the race with a different technique: it
 * keeps SIGURG blocked and consumes from a signalfd() descriptor instead.  We
 * don't need to register a signal handler or create our own self-pipe.  We
 * assume that any system that has Linux epoll() also has Linux signalfd().
 *
 * The kqueue() implementation waits for SIGURG with EVFILT_SIGNAL.
 *
 * The Windows implementation uses Windows events that are inherited by all
 * postmaster child processes. There's no need for the self-pipe trick there.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/waiteventset.rs
 *
 * Ported from waiteventset.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * Platform code.  The C includes <sys/epoll.h>, <sys/event.h>,
 * <sys/signalfd.h> and <poll.h> under HAVE_SYS_EPOLL_H, HAVE_SYS_EVENT_H,
 * HAVE_SYS_SIGNALFD_H and HAVE_POLL_H; pg_sys's system_headers.h does the
 * same.  The C then chooses the wait primitive and the latch wake-up with
 * two #if blocks of its own:
 *
 * #if defined(WAIT_USE_EPOLL) || defined(WAIT_USE_POLL) || \
 *     defined(WAIT_USE_KQUEUE) || defined(WAIT_USE_WIN32)
 * /- don't overwrite manual choice -/
 * #elif defined(HAVE_SYS_EPOLL_H)
 * #define WAIT_USE_EPOLL
 * #elif defined(HAVE_KQUEUE)
 * #define WAIT_USE_KQUEUE
 * #elif defined(HAVE_POLL)
 * #define WAIT_USE_POLL
 * #elif WIN32
 * #define WAIT_USE_WIN32
 * #else
 * #error "no wait set implementation available"
 * #endif
 *
 * #if defined(WAIT_USE_POLL) || defined(WAIT_USE_EPOLL)
 * #if defined(WAIT_USE_SELF_PIPE) || defined(WAIT_USE_SIGNALFD)
 * /- don't overwrite manual choice -/
 * #elif defined(WAIT_USE_EPOLL) && defined(HAVE_SYS_SIGNALFD_H)
 * #define WAIT_USE_SIGNALFD
 * #else
 * #define WAIT_USE_SELF_PIPE
 * #endif
 * #endif
 *
 * These two blocks are evaluated, unchanged, by the preprocessor in pg_sys's
 * manual_cfgs.h, on the same headers, and each symbol they leave defined
 * becomes a cfg of the same name (MANUAL_CFGS in pg_sys's build.rs); that
 * is the only place the choice is made.  So `#if defined(WAIT_USE_EPOLL)`
 * is `#[cfg(WAIT_USE_EPOLL)]` here.  An `#elif` is written as its own test
 * and the negations of the tests before it in the same chain, as the
 * preprocessor evaluates it.  macOS and the BSDs get WAIT_USE_KQUEUE; Linux
 * gets WAIT_USE_EPOLL and WAIT_USE_SIGNALFD; WAIT_USE_POLL (with
 * WAIT_USE_SELF_PIPE) only where there is neither, or by a developer's
 * choice; WAIT_USE_WIN32 on Windows.  `#ifdef WIN32` is `cfg(windows)`, and
 * POLLRDHUP is a cfg reported by manual_cfgs.h after <poll.h>.
 */

use core::ffi::*;
#[allow(unused_imports)]
use core::mem::{size_of, zeroed};
#[allow(unused_imports)]
use core::ptr::{null, null_mut, read_volatile, write_volatile};

#[cfg(all(WAIT_USE_POLL, POLLRDHUP, target_os = "linux", target_env = "gnu"))]
use pg_sys::libc::POLLRDHUP;
#[cfg(WAIT_USE_KQUEUE)]
use pg_sys::libc::{EACCES, ESRCH, NOTE_EXIT};
#[cfg(WAIT_USE_EPOLL)]
use pg_sys::libc::{EPOLL_CLOEXEC, EPOLLERR, EPOLLHUP, EPOLLIN, EPOLLOUT, EPOLLRDHUP};
use pg_sys::libc::{INT_MAX, errno};
#[cfg(WAIT_USE_SIGNALFD)]
use pg_sys::libc::{SFD_CLOEXEC, SFD_NONBLOCK, sigaddset, sigemptyset};
use pg_sys::*;

pg_check_decl!(InitializeWaitEventSupport());
pg_check_decl!(CreateWaitEventSet(_, _));
pg_check_decl!(FreeWaitEventSet(_));
pg_check_decl!(FreeWaitEventSetAfterFork(_));
pg_check_decl!(AddWaitEventToSet(_, _, _, _, _));
pg_check_decl!(ModifyWaitEvent(_, _, _, _));
pg_check_decl!(WaitEventSetWait(_, _, _, _, _));
pg_check_decl!(WaitEventSetCanReportClosed());
pg_check_decl!(GetNumRegisteredWaitEvents(_));
#[cfg(not(windows))]
pg_check_decl!(WakeupMyProc());
#[cfg(not(windows))]
pg_check_decl!(WakeupOtherProc(_));

/* typedef in waiteventset.h */
/* (the header only declares it: the bindings' pg_sys::WaitEventSet is
 * opaque, and the exported functions convert their pointers) */
#[repr(C)]
struct WaitEventSet {
    owner: ResourceOwner,

    nevents: c_int,       /* number of registered events */
    nevents_space: c_int, /* maximum number of events in this set */

    /*
     * Array, of nevents_space length, storing the definition of events this
     * set is waiting for.
     */
    events: *mut WaitEvent,

    /*
     * If WL_LATCH_SET is specified in any wait event, latch is a pointer to
     * said latch, and latch_pos the offset in the ->events array. This is
     * useful because we check the state of the latch before performing doing
     * syscalls related to waiting.
     */
    latch: *mut Latch,
    latch_pos: c_int,

    /*
     * WL_EXIT_ON_PM_DEATH is converted to WL_POSTMASTER_DEATH, but this flag
     * is set so that we'll exit immediately if postmaster death is detected,
     * instead of returning.
     */
    exit_on_postmaster_death: bool,

    #[cfg(WAIT_USE_EPOLL)]
    epoll_fd: c_int,
    /* epoll_wait returns events in a user provided arrays, allocate once */
    #[cfg(WAIT_USE_EPOLL)]
    epoll_ret_events: *mut epoll_event,
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    kqueue_fd: c_int,
    /* kevent returns events in a user provided arrays, allocate once */
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    kqueue_ret_events: *mut kevent,
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    report_postmaster_not_running: bool,
    /* poll expects events to be waited on every poll() call, prepare once */
    #[cfg(all(not(WAIT_USE_EPOLL), not(WAIT_USE_KQUEUE), WAIT_USE_POLL))]
    pollfds: *mut pollfd,

    /*
     * Array of windows events. The first element always contains
     * pgwin32_signal_event, so the remaining elements are offset by one (i.e.
     * event->pos + 1).
     */
    #[cfg(all(
        not(WAIT_USE_EPOLL),
        not(WAIT_USE_KQUEUE),
        not(WAIT_USE_POLL),
        WAIT_USE_WIN32
    ))]
    handles: *mut HANDLE,
}

/*
 * sizeof and offsetof of the C struct, from a C program with the struct
 * copied from waiteventset.c: kqueue on macOS arm64, poll on macOS arm64
 * (WAIT_USE_POLL defined by hand), epoll on Linux arm64 (rostgres-dev
 * image).  The fields before the platform's are the same everywhere.
 */
const _: () = {
    assert!(core::mem::offset_of!(WaitEventSet, owner) == 0);
    assert!(core::mem::offset_of!(WaitEventSet, nevents) == 8);
    assert!(core::mem::offset_of!(WaitEventSet, nevents_space) == 12);
    assert!(core::mem::offset_of!(WaitEventSet, events) == 16);
    assert!(core::mem::offset_of!(WaitEventSet, latch) == 24);
    assert!(core::mem::offset_of!(WaitEventSet, latch_pos) == 32);
    assert!(core::mem::offset_of!(WaitEventSet, exit_on_postmaster_death) == 36);
};
#[cfg(WAIT_USE_EPOLL)]
const _: () = {
    assert!(size_of::<WaitEventSet>() == 56);
    assert!(core::mem::offset_of!(WaitEventSet, epoll_fd) == 40);
    assert!(core::mem::offset_of!(WaitEventSet, epoll_ret_events) == 48);
};
#[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
const _: () = {
    assert!(size_of::<WaitEventSet>() == 64);
    assert!(core::mem::offset_of!(WaitEventSet, kqueue_fd) == 40);
    assert!(core::mem::offset_of!(WaitEventSet, kqueue_ret_events) == 48);
    assert!(core::mem::offset_of!(WaitEventSet, report_postmaster_not_running) == 56);
};
#[cfg(all(not(WAIT_USE_EPOLL), not(WAIT_USE_KQUEUE), WAIT_USE_POLL))]
const _: () = {
    assert!(size_of::<WaitEventSet>() == 48);
    assert!(core::mem::offset_of!(WaitEventSet, pollfds) == 40);
};

/* Are we currently in WaitLatch? The signal handler would like to know. */
/* (volatile sig_atomic_t: every access is a volatile read or write) */
#[cfg(not(windows))]
static mut waiting: sig_atomic_t = false as sig_atomic_t;

/* On Linux, we'll receive SIGURG via a signalfd file descriptor. */
#[cfg(WAIT_USE_SIGNALFD)]
static mut signal_fd: c_int = -1;

/* Read and write ends of the self-pipe */
#[cfg(WAIT_USE_SELF_PIPE)]
static mut selfpipe_readfd: c_int = -1;
#[cfg(WAIT_USE_SELF_PIPE)]
static mut selfpipe_writefd: c_int = -1;

/* Process owning the self-pipe --- needed for checking purposes */
#[cfg(WAIT_USE_SELF_PIPE)]
static mut selfpipe_owner_pid: c_int = 0;

/* Private function prototypes */
/* static void latch_sigurg_handler(SIGNAL_ARGS); */
/* static void sendSelfPipeByte(void); */

/* static void drain(void); (under WAIT_USE_SELF_PIPE || WAIT_USE_SIGNALFD) */

/* static void WaitEventAdjustEpoll(WaitEventSet *set, WaitEvent *event, int action); */
/* static void WaitEventAdjustKqueue(WaitEventSet *set, WaitEvent *event, int old_events); */
/* static void WaitEventAdjustPoll(WaitEventSet *set, WaitEvent *event); */
/* static void WaitEventAdjustWin32(WaitEventSet *set, WaitEvent *event); */

/* static inline int WaitEventSetWaitBlock(WaitEventSet *set, int cur_timeout,
 *                                         WaitEvent *occurred_events, int nevents); */

/* ResourceOwner support to hold WaitEventSets */
/* static void ResOwnerReleaseWaitEventSet(Datum res); */

static wait_event_set_resowner_desc: ResourceOwnerDesc = ResourceOwnerDesc {
    name: c"WaitEventSet".as_ptr(),
    release_phase: RESOURCE_RELEASE_AFTER_LOCKS,
    release_priority: RELEASE_PRIO_WAITEVENTSETS as ResourceReleasePriority,
    ReleaseResource: Some(ResOwnerReleaseWaitEventSet),
    DebugPrint: None,
};

/* Convenience wrappers over ResourceOwnerRemember/Forget */
#[inline]
unsafe fn ResourceOwnerRememberWaitEventSet(owner: ResourceOwner, set: *mut WaitEventSet) {
    ResourceOwnerRemember(
        owner,
        PointerGetDatum(set),
        &raw const wait_event_set_resowner_desc,
    );
}
#[inline]
unsafe fn ResourceOwnerForgetWaitEventSet(owner: ResourceOwner, set: *mut WaitEventSet) {
    ResourceOwnerForget(
        owner,
        PointerGetDatum(set),
        &raw const wait_event_set_resowner_desc,
    );
}

/*
 * Initialize the process-local wait event infrastructure.
 *
 * This must be called once during startup of any process that can wait on
 * latches, before it issues any InitLatch() or OwnLatch() calls.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeWaitEventSupport() {
    pg_func!(InitializeWaitEventSupport);
    #[cfg(WAIT_USE_SELF_PIPE)]
    {
        let mut pipefd: [c_int; 2] = [0; 2];

        if IsUnderPostmaster {
            /*
             * We might have inherited connections to a self-pipe created by the
             * postmaster.  It's critical that child processes create their own
             * self-pipes, of course, and we really want them to close the
             * inherited FDs for safety's sake.
             */
            if selfpipe_owner_pid != 0 {
                /* Assert we go through here but once in a child process */
                Assert!(selfpipe_owner_pid != MyProcPid);
                /* Release postmaster's pipe FDs; ignore any error */
                close(selfpipe_readfd);
                close(selfpipe_writefd);
                /* Clean up, just for safety's sake; we'll set these below */
                /* selfpipe_readfd = selfpipe_writefd = -1; */
                selfpipe_writefd = -1;
                selfpipe_readfd = selfpipe_writefd;
                selfpipe_owner_pid = 0;
                /* Keep fd.c's accounting straight */
                ReleaseExternalFD();
                ReleaseExternalFD();
            } else {
                /*
                 * Postmaster didn't create a self-pipe ... or else we're in an
                 * EXEC_BACKEND build, in which case it doesn't matter since the
                 * postmaster's pipe FDs were closed by the action of FD_CLOEXEC.
                 * fd.c won't have state to clean up, either.
                 */
                Assert!(selfpipe_readfd == -1);
            }
        } else {
            /* In postmaster or standalone backend, assert we do this but once */
            Assert!(selfpipe_readfd == -1);
            Assert!(selfpipe_owner_pid == 0);
        }

        /*
         * Set up the self-pipe that allows a signal handler to wake up the
         * poll()/epoll_wait() in WaitLatch. Make the write-end non-blocking, so
         * that SetLatch won't block if the event has already been set many times
         * filling the kernel buffer. Make the read-end non-blocking too, so that
         * we can easily clear the pipe by reading until EAGAIN or EWOULDBLOCK.
         * Also, make both FDs close-on-exec, since we surely do not want any
         * child processes messing with them.
         */
        if pipe(pipefd.as_mut_ptr()) < 0 {
            elog!(FATAL, "pipe() failed: %m");
        }
        if fcntl(pipefd[0], F_SETFL, O_NONBLOCK) == -1 {
            elog!(FATAL, "fcntl(F_SETFL) failed on read-end of self-pipe: %m");
        }
        if fcntl(pipefd[1], F_SETFL, O_NONBLOCK) == -1 {
            elog!(FATAL, "fcntl(F_SETFL) failed on write-end of self-pipe: %m");
        }
        if fcntl(pipefd[0], F_SETFD, FD_CLOEXEC) == -1 {
            elog!(FATAL, "fcntl(F_SETFD) failed on read-end of self-pipe: %m");
        }
        if fcntl(pipefd[1], F_SETFD, FD_CLOEXEC) == -1 {
            elog!(FATAL, "fcntl(F_SETFD) failed on write-end of self-pipe: %m");
        }

        selfpipe_readfd = pipefd[0];
        selfpipe_writefd = pipefd[1];
        selfpipe_owner_pid = MyProcPid;

        /* Tell fd.c about these two long-lived FDs */
        ReserveExternalFD();
        ReserveExternalFD();

        pqsignal(SIGURG, Some(latch_sigurg_handler));
    }

    #[cfg(WAIT_USE_SIGNALFD)]
    {
        let mut signalfd_mask: sigset_t = zeroed(); /* uninitialized in the C */

        if IsUnderPostmaster {
            /*
             * It would probably be safe to re-use the inherited signalfd since
             * signalfds only see the current process's pending signals, but it
             * seems less surprising to close it and create our own.
             */
            if signal_fd != -1 {
                /* Release postmaster's signal FD; ignore any error */
                close(signal_fd);
                signal_fd = -1;
                ReleaseExternalFD();
            }
        }

        /* Block SIGURG, because we'll receive it through a signalfd. */
        sigaddset(&raw mut UnBlockSig, SIGURG);

        /* Set up the signalfd to receive SIGURG notifications. */
        sigemptyset(&raw mut signalfd_mask);
        sigaddset(&raw mut signalfd_mask, SIGURG);
        signal_fd = signalfd(-1, &raw const signalfd_mask, SFD_NONBLOCK | SFD_CLOEXEC);
        if signal_fd < 0 {
            elog!(FATAL, "signalfd() failed");
        }
        ReserveExternalFD();
    }

    #[cfg(WAIT_USE_KQUEUE)]
    {
        /* Ignore SIGURG, because we'll receive it via kqueue. */
        pqsignal(SIGURG, PG_SIG_IGN());
    }
}

/*
 * Create a WaitEventSet with space for nevents different events to wait for.
 *
 * These events can then be efficiently waited upon together, using
 * WaitEventSetWait().
 *
 * The WaitEventSet is tracked by the given 'resowner'.  Use NULL for session
 * lifetime.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateWaitEventSet(
    resowner: ResourceOwner,
    nevents: c_int,
) -> *mut pg_sys::WaitEventSet {
    pg_func!(CreateWaitEventSet);
    let set: *mut WaitEventSet;
    let mut data: *mut c_char;
    let mut sz: Size = 0;

    /*
     * Use MAXALIGN size/alignment to guarantee that later uses of memory are
     * aligned correctly. E.g. epoll_event might need 8 byte alignment on some
     * platforms, but earlier allocations like WaitEventSet and WaitEvent
     * might not be sized to guarantee that when purely using sizeof().
     */
    /* (Size arithmetic throughout: nevents is converted to Size, as the
     * usual arithmetic conversions do with sizeof(...) * nevents, and every
     * product and sum wraps as the C's unsigned arithmetic does) */
    sz = sz.wrapping_add(MAXALIGN(size_of::<WaitEventSet>()));
    sz = sz.wrapping_add(MAXALIGN(
        size_of::<WaitEvent>().wrapping_mul(nevents as Size),
    ));

    #[cfg(WAIT_USE_EPOLL)]
    {
        sz = sz.wrapping_add(MAXALIGN(
            size_of::<epoll_event>().wrapping_mul(nevents as Size),
        ));
    }
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    {
        sz = sz.wrapping_add(MAXALIGN(size_of::<kevent>().wrapping_mul(nevents as Size)));
    }
    #[cfg(all(not(WAIT_USE_EPOLL), not(WAIT_USE_KQUEUE), WAIT_USE_POLL))]
    {
        sz = sz.wrapping_add(MAXALIGN(size_of::<pollfd>().wrapping_mul(nevents as Size)));
    }
    #[cfg(all(
        not(WAIT_USE_EPOLL),
        not(WAIT_USE_KQUEUE),
        not(WAIT_USE_POLL),
        WAIT_USE_WIN32
    ))]
    {
        /* need space for the pgwin32_signal_event */
        /* (nevents + 1 in int, then converted to Size) */
        sz = sz.wrapping_add(MAXALIGN(
            size_of::<HANDLE>().wrapping_mul(nevents.wrapping_add(1) as Size),
        ));
    }

    if !resowner.is_null() {
        ResourceOwnerEnlarge(resowner);
    }

    data = MemoryContextAllocZero(TopMemoryContext, sz) as *mut c_char;

    set = data as *mut WaitEventSet;
    data = data.wrapping_add(MAXALIGN(size_of::<WaitEventSet>()));

    (*set).events = data as *mut WaitEvent;
    data = data.wrapping_add(MAXALIGN(
        size_of::<WaitEvent>().wrapping_mul(nevents as Size),
    ));

    #[cfg(WAIT_USE_EPOLL)]
    {
        (*set).epoll_ret_events = data as *mut epoll_event;
        data = data.wrapping_add(MAXALIGN(
            size_of::<epoll_event>().wrapping_mul(nevents as Size),
        ));
    }
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    {
        (*set).kqueue_ret_events = data as *mut kevent;
        data = data.wrapping_add(MAXALIGN(size_of::<kevent>().wrapping_mul(nevents as Size)));
    }
    #[cfg(all(not(WAIT_USE_EPOLL), not(WAIT_USE_KQUEUE), WAIT_USE_POLL))]
    {
        (*set).pollfds = data as *mut pollfd;
        data = data.wrapping_add(MAXALIGN(size_of::<pollfd>().wrapping_mul(nevents as Size)));
    }
    #[cfg(all(
        not(WAIT_USE_EPOLL),
        not(WAIT_USE_KQUEUE),
        not(WAIT_USE_POLL),
        WAIT_USE_WIN32
    ))]
    {
        /* set->handles = (HANDLE) data; */
        (*set).handles = data as *mut HANDLE;
        data = data.wrapping_add(MAXALIGN(size_of::<HANDLE>().wrapping_mul(nevents as Size)));
    }
    /* (the C's last `data +=` is never read) */
    let _ = data;

    (*set).latch = null_mut();
    (*set).nevents_space = nevents;
    (*set).exit_on_postmaster_death = false;

    if !resowner.is_null() {
        ResourceOwnerRememberWaitEventSet(resowner, set);
        (*set).owner = resowner;
    }

    #[cfg(WAIT_USE_EPOLL)]
    {
        if !AcquireExternalFD() {
            elog!(ERROR, "AcquireExternalFD, for epoll_create1, failed: %m");
        }
        (*set).epoll_fd = epoll_create1(EPOLL_CLOEXEC);
        if (*set).epoll_fd < 0 {
            ReleaseExternalFD();
            elog!(ERROR, "epoll_create1 failed: %m");
        }
    }
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    {
        if !AcquireExternalFD() {
            elog!(ERROR, "AcquireExternalFD, for kqueue, failed: %m");
        }
        (*set).kqueue_fd = kqueue();
        if (*set).kqueue_fd < 0 {
            ReleaseExternalFD();
            elog!(ERROR, "kqueue failed: %m");
        }
        if fcntl((*set).kqueue_fd, F_SETFD, FD_CLOEXEC) == -1 {
            let save_errno: c_int = *errno();

            close((*set).kqueue_fd);
            ReleaseExternalFD();
            *errno() = save_errno;
            elog!(ERROR, "fcntl(F_SETFD) failed on kqueue descriptor: %m");
        }
        (*set).report_postmaster_not_running = false;
    }
    #[cfg(all(not(WAIT_USE_EPOLL), not(WAIT_USE_KQUEUE), WAIT_USE_WIN32))]
    {
        /*
         * To handle signals while waiting, we need to add a win32 specific event.
         * We accounted for the additional event at the top of this routine. See
         * port/win32/signal.c for more details.
         *
         * Note: pgwin32_signal_event should be first to ensure that it will be
         * reported when multiple events are set.  We want to guarantee that
         * pending signals are serviced.
         */
        *(*set).handles.add(0) = pgwin32_signal_event;
    }

    set as *mut pg_sys::WaitEventSet
}

/*
 * Free a previously created WaitEventSet.
 *
 * Note: preferably, this shouldn't have to free any resources that could be
 * inherited across an exec().  If it did, we'd likely leak those resources in
 * many scenarios.  For the epoll case, we ensure that by setting EPOLL_CLOEXEC
 * when the FD is created.  For the Windows case, we assume that the handles
 * involved are non-inheritable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeWaitEventSet(set: *mut pg_sys::WaitEventSet) {
    let set: *mut WaitEventSet = set as *mut WaitEventSet;

    if !(*set).owner.is_null() {
        ResourceOwnerForgetWaitEventSet((*set).owner, set);
        (*set).owner = null_mut();
    }

    #[cfg(WAIT_USE_EPOLL)]
    {
        close((*set).epoll_fd);
        ReleaseExternalFD();
    }
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    {
        close((*set).kqueue_fd);
        ReleaseExternalFD();
    }
    #[cfg(all(not(WAIT_USE_EPOLL), not(WAIT_USE_KQUEUE), WAIT_USE_WIN32))]
    {
        let mut cur_event: *mut WaitEvent = (*set).events;
        while cur_event < (*set).events.add((*set).nevents as usize) {
            if (*cur_event).events & WL_LATCH_SET as uint32 != 0 {
                /* uses the latch's HANDLE */
            } else if (*cur_event).events & WL_POSTMASTER_DEATH as uint32 != 0 {
                /* uses PostmasterHandle */
            } else {
                /* Clean up the event object we created for the socket */
                WSAEventSelect((*cur_event).fd, null_mut(), 0);
                WSACloseEvent(*(*set).handles.add(((*cur_event).pos + 1) as usize));
            }
            cur_event = cur_event.add(1);
        }
    }

    pfree(set as *mut c_void);
}

/*
 * Free a previously created WaitEventSet in a child process after a fork().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeWaitEventSetAfterFork(set: *mut pg_sys::WaitEventSet) {
    let set: *mut WaitEventSet = set as *mut WaitEventSet;

    #[cfg(WAIT_USE_EPOLL)]
    {
        close((*set).epoll_fd);
        ReleaseExternalFD();
    }
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    {
        /* kqueues are not normally inherited by child processes */
        ReleaseExternalFD();
    }

    pfree(set as *mut c_void);
}

/* ---
 * Add an event to the set. Possible events are:
 * - WL_LATCH_SET: Wait for the latch to be set
 * - WL_POSTMASTER_DEATH: Wait for postmaster to die
 * - WL_SOCKET_READABLE: Wait for socket to become readable,
 *	 can be combined in one event with other WL_SOCKET_* events
 * - WL_SOCKET_WRITEABLE: Wait for socket to become writeable,
 *	 can be combined with other WL_SOCKET_* events
 * - WL_SOCKET_CONNECTED: Wait for socket connection to be established,
 *	 can be combined with other WL_SOCKET_* events (on non-Windows
 *	 platforms, this is the same as WL_SOCKET_WRITEABLE)
 * - WL_SOCKET_ACCEPT: Wait for new connection to a server socket,
 *	 can be combined with other WL_SOCKET_* events (on non-Windows
 *	 platforms, this is the same as WL_SOCKET_READABLE)
 * - WL_SOCKET_CLOSED: Wait for socket to be closed by remote peer.
 * - WL_EXIT_ON_PM_DEATH: Exit immediately if the postmaster dies
 *
 * Returns the offset in WaitEventSet->events (starting from 0), which can be
 * used to modify previously added wait events using ModifyWaitEvent().
 *
 * In the WL_LATCH_SET case the latch must be owned by the current process,
 * i.e. it must be a process-local latch initialized with InitLatch, or a
 * shared latch associated with the current process by calling OwnLatch.
 *
 * In the WL_SOCKET_READABLE/WRITEABLE/CONNECTED/ACCEPT cases, EOF and error
 * conditions cause the socket to be reported as readable/writable/connected,
 * so that the caller can deal with the condition.
 *
 * The user_data pointer specified here will be set for the events returned
 * by WaitEventSetWait(), allowing to easily associate additional data with
 * events.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddWaitEventToSet(
    set: *mut pg_sys::WaitEventSet,
    mut events: uint32,
    fd: pgsocket,
    latch: *mut Latch,
    user_data: *mut c_void,
) -> c_int {
    pg_func!(AddWaitEventToSet);
    let set: *mut WaitEventSet = set as *mut WaitEventSet;
    let event: *mut WaitEvent;

    /* not enough space */
    Assert!((*set).nevents < (*set).nevents_space);

    if events == WL_EXIT_ON_PM_DEATH as uint32 {
        events = WL_POSTMASTER_DEATH as uint32;
        (*set).exit_on_postmaster_death = true;
    }

    if !latch.is_null() {
        if (*latch).owner_pid != MyProcPid {
            elog!(ERROR, "cannot wait on a latch owned by another process");
        }
        if !(*set).latch.is_null() {
            elog!(ERROR, "cannot wait on more than one latch");
        }
        if (events & WL_LATCH_SET as uint32) != WL_LATCH_SET as uint32 {
            elog!(ERROR, "latch events only support being set");
        }
    } else {
        if events & WL_LATCH_SET as uint32 != 0 {
            elog!(ERROR, "cannot wait on latch without a specified latch");
        }
    }

    /* waiting for socket readiness without a socket indicates a bug */
    if fd == PGINVALID_SOCKET && (events & WL_SOCKET_MASK as uint32) != 0 {
        elog!(ERROR, "cannot wait on socket event without a socket");
    }

    /* (nevents < nevents_space, asserted above: an index into the array) */
    event = (*set).events.offset((*set).nevents as isize);
    (*event).pos = (*set).nevents;
    (*set).nevents += 1;
    (*event).fd = fd;
    (*event).events = events;
    (*event).user_data = user_data;
    #[cfg(windows)]
    {
        (*event).reset = false;
    }

    if events == WL_LATCH_SET as uint32 {
        (*set).latch = latch;
        (*set).latch_pos = (*event).pos;
        #[cfg(WAIT_USE_SELF_PIPE)]
        {
            (*event).fd = selfpipe_readfd;
        }
        #[cfg(all(not(WAIT_USE_SELF_PIPE), WAIT_USE_SIGNALFD))]
        {
            (*event).fd = signal_fd;
        }
        #[cfg(all(not(WAIT_USE_SELF_PIPE), not(WAIT_USE_SIGNALFD)))]
        {
            (*event).fd = PGINVALID_SOCKET;
            #[cfg(WAIT_USE_EPOLL)]
            {
                return (*event).pos;
            }
        }
    } else if events == WL_POSTMASTER_DEATH as uint32 {
        #[cfg(not(windows))]
        {
            (*event).fd = postmaster_alive_fds[POSTMASTER_FD_WATCH as usize];
        }
    }

    /* perform wait primitive specific initialization, if needed */
    #[cfg(WAIT_USE_EPOLL)]
    WaitEventAdjustEpoll(set, event, EPOLL_CTL_ADD);
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    WaitEventAdjustKqueue(set, event, 0);
    #[cfg(all(not(WAIT_USE_EPOLL), not(WAIT_USE_KQUEUE), WAIT_USE_POLL))]
    WaitEventAdjustPoll(set, event);
    #[cfg(all(
        not(WAIT_USE_EPOLL),
        not(WAIT_USE_KQUEUE),
        not(WAIT_USE_POLL),
        WAIT_USE_WIN32
    ))]
    WaitEventAdjustWin32(set, event);

    (*event).pos
}

/*
 * Change the event mask and, in the WL_LATCH_SET case, the latch associated
 * with the WaitEvent.  The latch may be changed to NULL to disable the latch
 * temporarily, and then set back to a latch later.
 *
 * 'pos' is the id returned by AddWaitEventToSet.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ModifyWaitEvent(
    set: *mut pg_sys::WaitEventSet,
    pos: c_int,
    events: uint32,
    latch: *mut Latch,
) {
    pg_func!(ModifyWaitEvent);
    let set: *mut WaitEventSet = set as *mut WaitEventSet;
    let event: *mut WaitEvent;
    #[cfg(WAIT_USE_KQUEUE)]
    let old_events: c_int;

    Assert!(pos < (*set).nevents);

    event = (*set).events.offset(pos as isize);
    #[cfg(WAIT_USE_KQUEUE)]
    {
        /* (uint32 to int, as the C's assignment converts it) */
        old_events = (*event).events as c_int;
    }

    /*
     * Allow switching between WL_POSTMASTER_DEATH and WL_EXIT_ON_PM_DEATH.
     *
     * Note that because WL_EXIT_ON_PM_DEATH is mapped to WL_POSTMASTER_DEATH
     * in AddWaitEventToSet(), this needs to be checked before the fast-path
     * below that checks if 'events' has changed.
     */
    if (*event).events == WL_POSTMASTER_DEATH as uint32 {
        if events != WL_POSTMASTER_DEATH as uint32 && events != WL_EXIT_ON_PM_DEATH as uint32 {
            elog!(ERROR, "cannot remove postmaster death event");
        }
        (*set).exit_on_postmaster_death = (events & WL_EXIT_ON_PM_DEATH as uint32) != 0;
        return;
    }

    /*
     * If neither the event mask nor the associated latch changes, return
     * early. That's an important optimization for some sockets, where
     * ModifyWaitEvent is frequently used to switch from waiting for reads to
     * waiting on writes.
     */
    if events == (*event).events
        && ((*event).events & WL_LATCH_SET as uint32 == 0 || (*set).latch == latch)
    {
        return;
    }

    if (*event).events & WL_LATCH_SET as uint32 != 0 && events != (*event).events {
        elog!(ERROR, "cannot modify latch event");
    }

    /* FIXME: validate event mask */
    (*event).events = events;

    if events == WL_LATCH_SET as uint32 {
        if !latch.is_null() && (*latch).owner_pid != MyProcPid {
            elog!(ERROR, "cannot wait on a latch owned by another process");
        }
        (*set).latch = latch;

        /*
         * On Unix, we don't need to modify the kernel object because the
         * underlying pipe (if there is one) is the same for all latches so we
         * can return immediately.  On Windows, we need to update our array of
         * handles, but we leave the old one in place and tolerate spurious
         * wakeups if the latch is disabled.
         */
        #[cfg(WAIT_USE_WIN32)]
        {
            if latch.is_null() {
                return;
            }
        }
        #[cfg(not(WAIT_USE_WIN32))]
        {
            return;
        }
    }

    #[cfg(WAIT_USE_EPOLL)]
    WaitEventAdjustEpoll(set, event, EPOLL_CTL_MOD);
    #[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
    WaitEventAdjustKqueue(set, event, old_events);
    #[cfg(all(not(WAIT_USE_EPOLL), not(WAIT_USE_KQUEUE), WAIT_USE_POLL))]
    WaitEventAdjustPoll(set, event);
    #[cfg(all(
        not(WAIT_USE_EPOLL),
        not(WAIT_USE_KQUEUE),
        not(WAIT_USE_POLL),
        WAIT_USE_WIN32
    ))]
    WaitEventAdjustWin32(set, event);
}

/*
 * action can be one of EPOLL_CTL_ADD | EPOLL_CTL_MOD | EPOLL_CTL_DEL
 */
#[cfg(WAIT_USE_EPOLL)]
unsafe fn WaitEventAdjustEpoll(set: *mut WaitEventSet, event: *mut WaitEvent, action: c_int) {
    pg_func!(WaitEventAdjustEpoll);
    let mut epoll_ev: epoll_event = zeroed(); /* uninitialized in the C */
    let rc: c_int;

    /* pointer to our event, returned by epoll_wait */
    epoll_ev.data.ptr = event as *mut c_void;
    /* always wait for errors */
    /* (the int constants converted to the uint32_t field) */
    epoll_ev.events = (EPOLLERR | EPOLLHUP) as uint32;

    /* prepare pollfd entry once */
    if (*event).events == WL_LATCH_SET as uint32 {
        Assert!(!(*set).latch.is_null());
        epoll_ev.events |= EPOLLIN as uint32;
    } else if (*event).events == WL_POSTMASTER_DEATH as uint32 {
        epoll_ev.events |= EPOLLIN as uint32;
    } else {
        Assert!((*event).fd != PGINVALID_SOCKET);
        Assert!(
            (*event).events
                & (WL_SOCKET_READABLE | WL_SOCKET_WRITEABLE | WL_SOCKET_CLOSED) as uint32
                != 0
        );

        if (*event).events & WL_SOCKET_READABLE as uint32 != 0 {
            epoll_ev.events |= EPOLLIN as uint32;
        }
        if (*event).events & WL_SOCKET_WRITEABLE as uint32 != 0 {
            epoll_ev.events |= EPOLLOUT as uint32;
        }
        if (*event).events & WL_SOCKET_CLOSED as uint32 != 0 {
            epoll_ev.events |= EPOLLRDHUP as uint32;
        }
    }

    /*
     * Even though unused, we also pass epoll_ev as the data argument if
     * EPOLL_CTL_DEL is passed as action.  There used to be an epoll bug
     * requiring that, and actually it makes the code simpler...
     */
    rc = epoll_ctl((*set).epoll_fd, action, (*event).fd, &raw mut epoll_ev);

    if rc < 0 {
        ereport!(
            ERROR,
            errcode_for_socket_access(),
            errmsg!("%s() failed: %m", c"epoll_ctl".as_ptr())
        );
    }
}

#[cfg(WAIT_USE_POLL)]
unsafe fn WaitEventAdjustPoll(set: *mut WaitEventSet, event: *mut WaitEvent) {
    let pollfd: *mut pollfd = (*set).pollfds.offset((*event).pos as isize);

    (*pollfd).revents = 0;
    (*pollfd).fd = (*event).fd;

    /* prepare pollfd entry once */
    /* (events is a short: each int constant is converted to it, and each
     * |= is computed in int and converted back) */
    if (*event).events == WL_LATCH_SET as uint32 {
        Assert!(!(*set).latch.is_null());
        (*pollfd).events = POLLIN as c_short;
    } else if (*event).events == WL_POSTMASTER_DEATH as uint32 {
        (*pollfd).events = POLLIN as c_short;
    } else {
        Assert!(
            (*event).events
                & (WL_SOCKET_READABLE | WL_SOCKET_WRITEABLE | WL_SOCKET_CLOSED) as uint32
                != 0
        );
        (*pollfd).events = 0;
        if (*event).events & WL_SOCKET_READABLE as uint32 != 0 {
            (*pollfd).events = ((*pollfd).events as c_int | POLLIN) as c_short;
        }
        if (*event).events & WL_SOCKET_WRITEABLE as uint32 != 0 {
            (*pollfd).events = ((*pollfd).events as c_int | POLLOUT) as c_short;
        }
        #[cfg(POLLRDHUP)]
        {
            if (*event).events & WL_SOCKET_CLOSED as uint32 != 0 {
                (*pollfd).events = ((*pollfd).events as c_int | POLLRDHUP) as c_short;
            }
        }
    }

    Assert!((*event).fd != PGINVALID_SOCKET);
}

/*
 * On most BSD family systems, the udata member of struct kevent is of type
 * void *, so we could directly convert to/from WaitEvent *.  Unfortunately,
 * NetBSD has it as intptr_t, so here we wallpaper over that difference with
 * an lvalue cast.
 */
/// `#define AccessWaitEvent(k_ev) (*((WaitEvent **)(&(k_ev)->udata)))`
///
/// An lvalue: the function returns its address, which the caller
/// dereferences.
#[cfg(WAIT_USE_KQUEUE)]
#[inline(always)]
unsafe fn AccessWaitEvent(k_ev: *mut kevent) -> *mut *mut WaitEvent {
    (&raw mut (*k_ev).udata) as *mut *mut WaitEvent
}

/* (each field is assigned the C's value, converted to the field's type as
 * the C's assignment converts it: ident is a uintptr_t, from an int, which
 * is sign-extended; filter an int16_t; flags an unsigned short; fflags an
 * unsigned int; data an intptr_t) */
#[cfg(WAIT_USE_KQUEUE)]
#[inline]
unsafe fn WaitEventAdjustKqueueAdd(
    k_ev: *mut kevent,
    filter: c_int,
    action: c_int,
    event: *mut WaitEvent,
) {
    (*k_ev).ident = (*event).fd as _;
    (*k_ev).filter = filter as _;
    (*k_ev).flags = action as _;
    (*k_ev).fflags = 0;
    (*k_ev).data = 0;
    *AccessWaitEvent(k_ev) = event;
}

#[cfg(WAIT_USE_KQUEUE)]
#[inline]
unsafe fn WaitEventAdjustKqueueAddPostmaster(k_ev: *mut kevent, event: *mut WaitEvent) {
    /* For now postmaster death can only be added, not removed. */
    (*k_ev).ident = PostmasterPid as _;
    (*k_ev).filter = EVFILT_PROC as _;
    (*k_ev).flags = EV_ADD as _;
    (*k_ev).fflags = NOTE_EXIT as _;
    (*k_ev).data = 0;
    *AccessWaitEvent(k_ev) = event;
}

#[cfg(WAIT_USE_KQUEUE)]
#[inline]
unsafe fn WaitEventAdjustKqueueAddLatch(k_ev: *mut kevent, event: *mut WaitEvent) {
    /* For now latch can only be added, not removed. */
    (*k_ev).ident = SIGURG as _;
    (*k_ev).filter = EVFILT_SIGNAL as _;
    (*k_ev).flags = EV_ADD as _;
    (*k_ev).fflags = 0;
    (*k_ev).data = 0;
    *AccessWaitEvent(k_ev) = event;
}

/*
 * old_events is the previous event mask, used to compute what has changed.
 */
#[cfg(WAIT_USE_KQUEUE)]
unsafe fn WaitEventAdjustKqueue(set: *mut WaitEventSet, event: *mut WaitEvent, old_events: c_int) {
    pg_func!(WaitEventAdjustKqueue);
    let rc: c_int;
    let mut k_ev: [kevent; 2] = zeroed(); /* uninitialized in the C */
    let mut count: c_int = 0;
    let mut new_filt_read: bool = false;
    let mut old_filt_read: bool = false;
    let mut new_filt_write: bool = false;
    let mut old_filt_write: bool = false;

    /* (int against uint32: compared as unsigned) */
    if old_events as uint32 == (*event).events {
        return;
    }

    Assert!((*event).events != WL_LATCH_SET as uint32 || !(*set).latch.is_null());
    Assert!(
        (*event).events == WL_LATCH_SET as uint32
            || (*event).events == WL_POSTMASTER_DEATH as uint32
            || ((*event).events
                & (WL_SOCKET_READABLE | WL_SOCKET_WRITEABLE | WL_SOCKET_CLOSED) as uint32)
                != 0
    );

    /* (&k_ev[count++]: the address with the old count, then the increment;
     * count is at most 2, asserted below) */
    if (*event).events == WL_POSTMASTER_DEATH as uint32 {
        /*
         * Unlike all the other implementations, we detect postmaster death
         * using process notification instead of waiting on the postmaster
         * alive pipe.
         */
        WaitEventAdjustKqueueAddPostmaster(
            (&raw mut k_ev as *mut kevent).offset(count as isize),
            event,
        );
        count += 1;
    } else if (*event).events == WL_LATCH_SET as uint32 {
        /* We detect latch wakeup using a signal event. */
        WaitEventAdjustKqueueAddLatch((&raw mut k_ev as *mut kevent).offset(count as isize), event);
        count += 1;
    } else {
        /*
         * We need to compute the adds and deletes required to get from the
         * old event mask to the new event mask, since kevent treats readable
         * and writable as separate events.
         */
        if old_events & (WL_SOCKET_READABLE | WL_SOCKET_CLOSED) != 0 {
            old_filt_read = true;
        }
        if (*event).events & (WL_SOCKET_READABLE | WL_SOCKET_CLOSED) as uint32 != 0 {
            new_filt_read = true;
        }
        if old_events & WL_SOCKET_WRITEABLE != 0 {
            old_filt_write = true;
        }
        if (*event).events & WL_SOCKET_WRITEABLE as uint32 != 0 {
            new_filt_write = true;
        }
        if old_filt_read && !new_filt_read {
            WaitEventAdjustKqueueAdd(
                (&raw mut k_ev as *mut kevent).offset(count as isize),
                EVFILT_READ,
                EV_DELETE,
                event,
            );
            count += 1;
        } else if !old_filt_read && new_filt_read {
            WaitEventAdjustKqueueAdd(
                (&raw mut k_ev as *mut kevent).offset(count as isize),
                EVFILT_READ,
                EV_ADD,
                event,
            );
            count += 1;
        }
        if old_filt_write && !new_filt_write {
            WaitEventAdjustKqueueAdd(
                (&raw mut k_ev as *mut kevent).offset(count as isize),
                EVFILT_WRITE,
                EV_DELETE,
                event,
            );
            count += 1;
        } else if !old_filt_write && new_filt_write {
            WaitEventAdjustKqueueAdd(
                (&raw mut k_ev as *mut kevent).offset(count as isize),
                EVFILT_WRITE,
                EV_ADD,
                event,
            );
            count += 1;
        }
    }

    /* For WL_SOCKET_READ -> WL_SOCKET_CLOSED, no change needed. */
    if count == 0 {
        return;
    }

    Assert!(count <= 2);

    rc = kevent(
        (*set).kqueue_fd,
        &raw const k_ev as *const kevent,
        count,
        null_mut(),
        0,
        null(),
    );

    /*
     * When adding the postmaster's pid, we have to consider that it might
     * already have exited and perhaps even been replaced by another process
     * with the same pid.  If so, we have to defer reporting this as an event
     * until the next call to WaitEventSetWaitBlock().
     */

    if rc < 0 {
        if (*event).events == WL_POSTMASTER_DEATH as uint32
            && (*errno() == ESRCH || *errno() == EACCES)
        {
            (*set).report_postmaster_not_running = true;
        } else {
            ereport!(
                ERROR,
                errcode_for_socket_access(),
                errmsg!("%s() failed: %m", c"kevent".as_ptr())
            );
        }
    } else if (*event).events == WL_POSTMASTER_DEATH as uint32
        && PostmasterPid != getppid()
        && !PostmasterIsAlive()
    {
        /*
         * The extra PostmasterIsAliveInternal() check prevents false alarms
         * on systems that give a different value for getppid() while being
         * traced by a debugger.
         */
        (*set).report_postmaster_not_running = true;
    }
}

#[cfg(WAIT_USE_WIN32)]
const _: () = assert!(WSA_INVALID_EVENT.is_null()); /* StaticAssertDecl(WSA_INVALID_EVENT == NULL, "") */

#[cfg(WAIT_USE_WIN32)]
unsafe fn WaitEventAdjustWin32(set: *mut WaitEventSet, event: *mut WaitEvent) {
    pg_func!(WaitEventAdjustWin32);
    let handle: *mut HANDLE = (*set).handles.offset(((*event).pos + 1) as isize);

    if (*event).events == WL_LATCH_SET as uint32 {
        Assert!(!(*set).latch.is_null());
        *handle = (*(*set).latch).event;
    } else if (*event).events == WL_POSTMASTER_DEATH as uint32 {
        *handle = PostmasterHandle;
    } else {
        let mut flags: c_int = FD_CLOSE; /* always check for errors/EOF */

        if (*event).events & WL_SOCKET_READABLE as uint32 != 0 {
            flags |= FD_READ;
        }
        if (*event).events & WL_SOCKET_WRITEABLE as uint32 != 0 {
            flags |= FD_WRITE;
        }
        if (*event).events & WL_SOCKET_CONNECTED as uint32 != 0 {
            flags |= FD_CONNECT;
        }
        if (*event).events & WL_SOCKET_ACCEPT as uint32 != 0 {
            flags |= FD_ACCEPT;
        }

        if *handle == WSA_INVALID_EVENT {
            *handle = WSACreateEvent();
            if *handle == WSA_INVALID_EVENT {
                elog!(
                    ERROR,
                    "failed to create event for socket: error code %d",
                    WSAGetLastError()
                );
            }
        }
        if WSAEventSelect((*event).fd, *handle, flags) != 0 {
            elog!(
                ERROR,
                "failed to set up event for socket: error code %d",
                WSAGetLastError()
            );
        }

        Assert!((*event).fd != PGINVALID_SOCKET);
    }
}

/*
 * Wait for events added to the set to happen, or until the timeout is
 * reached.  At most nevents occurred events are returned.
 *
 * If timeout = -1, block until an event occurs; if 0, check sockets for
 * readiness, but don't block; if > 0, block for at most timeout milliseconds.
 *
 * Returns the number of events occurred, or 0 if the timeout was reached.
 *
 * Returned events will have the fd, pos, user_data fields set to the
 * values associated with the registered event.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitEventSetWait(
    set: *mut pg_sys::WaitEventSet,
    mut timeout: c_long,
    mut occurred_events: *mut WaitEvent,
    nevents: c_int,
    wait_event_info: uint32,
) -> c_int {
    let set: *mut WaitEventSet = set as *mut WaitEventSet;
    let mut returned_events: c_int = 0;
    let mut start_time: instr_time = instr_time { ticks: 0 }; /* set on both paths below */
    let mut cur_time: instr_time = instr_time { ticks: 0 }; /* uninitialized in the C */
    let mut cur_timeout: c_long = -1;

    Assert!(nevents > 0);

    /*
     * Initialize timeout if requested.  We must record the current time so
     * that we can determine the remaining timeout if interrupted.
     */
    if timeout >= 0 {
        INSTR_TIME_SET_CURRENT(&raw mut start_time);
        Assert!(timeout >= 0 && timeout <= INT_MAX as c_long);
        cur_timeout = timeout;
    } else {
        INSTR_TIME_SET_ZERO(&raw mut start_time);
    }

    pgstat_report_wait_start(wait_event_info);

    #[cfg(not(windows))]
    {
        write_volatile(&raw mut waiting, true as sig_atomic_t);
    }
    #[cfg(windows)]
    {
        /* Ensure that signals are serviced even if latch is already set */
        pgwin32_dispatch_queued_signals();
    }
    while returned_events == 0 {
        let rc: c_int;

        /*
         * Check if the latch is set already first.  If so, we either exit
         * immediately or ask the kernel for further events available right
         * now without waiting, depending on how many events the caller wants.
         *
         * If someone sets the latch between this and the
         * WaitEventSetWaitBlock() below, the setter will write a byte to the
         * pipe (or signal us and the signal handler will do that), and the
         * readiness routine will return immediately.
         *
         * On unix, If there's a pending byte in the self pipe, we'll notice
         * whenever blocking. Only clearing the pipe in that case avoids
         * having to drain it every time WaitLatchOrSocket() is used. Should
         * the pipe-buffer fill up we're still ok, because the pipe is in
         * nonblocking mode. It's unlikely for that to happen, because the
         * self pipe isn't filled unless we're blocking (waiting = true), or
         * from inside a signal handler in latch_sigurg_handler().
         *
         * On windows, we'll also notice if there's a pending event for the
         * latch when blocking, but there's no danger of anything filling up,
         * as "Setting an event that is already set has no effect.".
         *
         * Note: we assume that the kernel calls involved in latch management
         * will provide adequate synchronization on machines with weak memory
         * ordering, so that we cannot miss seeing is_set if a notification
         * has already been queued.
         */
        /* (the Latch's fields are plain sig_atomic_t, read and written
         * plainly, as in the C; the barrier and the system calls in between
         * order them) */
        if !(*set).latch.is_null() && (*(*set).latch).is_set == 0 {
            /* about to sleep on a latch */
            (*(*set).latch).maybe_sleeping = true as sig_atomic_t;
            pg_memory_barrier();
            /* and recheck */
        }

        if !(*set).latch.is_null() && (*(*set).latch).is_set != 0 {
            (*occurred_events).fd = PGINVALID_SOCKET;
            (*occurred_events).pos = (*set).latch_pos;
            (*occurred_events).user_data =
                (*(*set).events.offset((*set).latch_pos as isize)).user_data;
            (*occurred_events).events = WL_LATCH_SET as uint32;
            occurred_events = occurred_events.add(1);
            /* (at most nevents, by the test below) */
            returned_events += 1;

            /* could have been set above */
            (*(*set).latch).maybe_sleeping = false as sig_atomic_t;

            if returned_events == nevents {
                break; /* output buffer full already */
            }

            /*
             * Even though we already have an event, we'll poll just once with
             * zero timeout to see what non-latch events we can fit into the
             * output buffer at the same time.
             */
            cur_timeout = 0;
            timeout = 0;
        }

        /*
         * Wait for events using the readiness primitive chosen at the top of
         * this file. If -1 is returned, a timeout has occurred, if 0 we have
         * to retry, everything >= 1 is the number of returned events.
         */
        /* (cur_timeout, a long, is converted to the int parameter; it is at
         * most timeout, which is at most INT_MAX; nevents - returned_events
         * is positive, returned_events being less than nevents here) */
        rc = WaitEventSetWaitBlock(
            set,
            cur_timeout as c_int,
            occurred_events,
            nevents - returned_events,
        );

        if !(*set).latch.is_null() && (*(*set).latch).maybe_sleeping != 0 {
            (*(*set).latch).maybe_sleeping = false as sig_atomic_t;
        }

        if rc == -1 {
            break; /* timeout occurred */
        } else {
            /* (rc is at most the nevents passed: the sum is at most nevents) */
            returned_events += rc;
        }

        /* If we're not done, update cur_timeout for next iteration */
        if returned_events == 0 && timeout >= 0 {
            INSTR_TIME_SET_CURRENT(&raw mut cur_time);
            INSTR_TIME_SUBTRACT(&raw mut cur_time, start_time);
            /* ((long) of a double: the elapsed milliseconds, which fit a long;
             * the subtraction is long arithmetic) */
            cur_timeout = timeout.wrapping_sub(INSTR_TIME_GET_MILLISEC(cur_time) as c_long);
            if cur_timeout <= 0 {
                break;
            }
        }
    }
    #[cfg(not(windows))]
    {
        write_volatile(&raw mut waiting, false as sig_atomic_t);
    }

    pgstat_report_wait_end();

    returned_events
}

/*
 * Wait using linux's epoll_wait(2).
 *
 * This is the preferable wait method, as several readiness notifications are
 * delivered, without having to iterate through all of set->events. The return
 * epoll_event struct contain a pointer to our events, making association
 * easy.
 */
#[cfg(WAIT_USE_EPOLL)]
#[inline]
unsafe fn WaitEventSetWaitBlock(
    set: *mut WaitEventSet,
    cur_timeout: c_int,
    mut occurred_events: *mut WaitEvent,
    nevents: c_int,
) -> c_int {
    pg_func!(WaitEventSetWaitBlock);
    let mut returned_events: c_int = 0;
    let rc: c_int;
    let mut cur_event: *mut WaitEvent;
    let mut cur_epoll_event: *mut epoll_event;

    /* Sleep */
    rc = epoll_wait(
        (*set).epoll_fd,
        (*set).epoll_ret_events,
        Min(nevents, (*set).nevents_space),
        cur_timeout,
    );

    /* Check return code */
    if rc < 0 {
        /* EINTR is okay, otherwise complain */
        if *errno() != EINTR {
            write_volatile(&raw mut waiting, false as sig_atomic_t);
            ereport!(
                ERROR,
                errcode_for_socket_access(),
                errmsg!("%s() failed: %m", c"epoll_wait".as_ptr())
            );
        }
        return 0;
    } else if rc == 0 {
        /* timeout exceeded */
        return -1;
    }

    /*
     * At least one event occurred, iterate over the returned epoll events
     * until they're either all processed, or we've returned all the events
     * the caller desired.
     */
    cur_epoll_event = (*set).epoll_ret_events;
    while cur_epoll_event < (*set).epoll_ret_events.add(rc as usize) && returned_events < nevents {
        /* epoll's data pointer is set to the associated WaitEvent */
        cur_event = (*cur_epoll_event).data.ptr as *mut WaitEvent;

        (*occurred_events).pos = (*cur_event).pos;
        (*occurred_events).user_data = (*cur_event).user_data;
        (*occurred_events).events = 0;

        if (*cur_event).events == WL_LATCH_SET as uint32
            && (*cur_epoll_event).events & (EPOLLIN | EPOLLERR | EPOLLHUP) as uint32 != 0
        {
            /* Drain the signalfd. */
            drain();

            if !(*set).latch.is_null()
                && (*(*set).latch).maybe_sleeping != 0
                && (*(*set).latch).is_set != 0
            {
                (*occurred_events).fd = PGINVALID_SOCKET;
                (*occurred_events).events = WL_LATCH_SET as uint32;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        } else if (*cur_event).events == WL_POSTMASTER_DEATH as uint32
            && (*cur_epoll_event).events & (EPOLLIN | EPOLLERR | EPOLLHUP) as uint32 != 0
        {
            /*
             * We expect an EPOLLHUP when the remote end is closed, but
             * because we don't expect the pipe to become readable or to have
             * any errors either, treat those cases as postmaster death, too.
             *
             * Be paranoid about a spurious event signaling the postmaster as
             * being dead.  There have been reports about that happening with
             * older primitives (select(2) to be specific), and a spurious
             * WL_POSTMASTER_DEATH event would be painful. Re-checking doesn't
             * cost much.
             */
            if !PostmasterIsAliveInternal() {
                if (*set).exit_on_postmaster_death {
                    proc_exit(1);
                }
                (*occurred_events).fd = PGINVALID_SOCKET;
                (*occurred_events).events = WL_POSTMASTER_DEATH as uint32;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        } else if (*cur_event).events
            & (WL_SOCKET_READABLE | WL_SOCKET_WRITEABLE | WL_SOCKET_CLOSED) as uint32
            != 0
        {
            Assert!((*cur_event).fd != PGINVALID_SOCKET);

            if ((*cur_event).events & WL_SOCKET_READABLE as uint32 != 0)
                && ((*cur_epoll_event).events & (EPOLLIN | EPOLLERR | EPOLLHUP) as uint32 != 0)
            {
                /* data available in socket, or EOF */
                (*occurred_events).events |= WL_SOCKET_READABLE as uint32;
            }

            if ((*cur_event).events & WL_SOCKET_WRITEABLE as uint32 != 0)
                && ((*cur_epoll_event).events & (EPOLLOUT | EPOLLERR | EPOLLHUP) as uint32 != 0)
            {
                /* writable, or EOF */
                (*occurred_events).events |= WL_SOCKET_WRITEABLE as uint32;
            }

            if ((*cur_event).events & WL_SOCKET_CLOSED as uint32 != 0)
                && ((*cur_epoll_event).events & (EPOLLRDHUP | EPOLLERR | EPOLLHUP) as uint32 != 0)
            {
                /* remote peer shut down, or error */
                (*occurred_events).events |= WL_SOCKET_CLOSED as uint32;
            }

            if (*occurred_events).events != 0 {
                (*occurred_events).fd = (*cur_event).fd;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        }
        cur_epoll_event = cur_epoll_event.add(1);
    }

    returned_events
}

/*
 * Wait using kevent(2) on BSD-family systems and macOS.
 *
 * For now this mirrors the epoll code, but in future it could modify the fd
 * set in the same call to kevent as it uses for waiting instead of doing that
 * with separate system calls.
 */
#[cfg(all(not(WAIT_USE_EPOLL), WAIT_USE_KQUEUE))]
unsafe fn WaitEventSetWaitBlock(
    set: *mut WaitEventSet,
    cur_timeout: c_int,
    mut occurred_events: *mut WaitEvent,
    nevents: c_int,
) -> c_int {
    pg_func!(WaitEventSetWaitBlock);
    let mut returned_events: c_int = 0;
    let rc: c_int;
    let mut cur_event: *mut WaitEvent;
    let mut cur_kqueue_event: *mut kevent;
    let mut timeout: timespec = zeroed(); /* uninitialized in the C */
    let timeout_p: *mut timespec;

    if cur_timeout < 0 {
        timeout_p = null_mut();
    } else {
        /* (int arithmetic, converted to the fields' types; cur_timeout is
         * not negative here, so (cur_timeout % 1000) * 1000000 is at most
         * 999000000 and fits an int) */
        timeout.tv_sec = (cur_timeout / 1000) as _;
        timeout.tv_nsec = ((cur_timeout % 1000) * 1000000) as _;
        timeout_p = &raw mut timeout;
    }

    /*
     * Report postmaster events discovered by WaitEventAdjustKqueue() or an
     * earlier call to WaitEventSetWait().
     */
    if unlikely((*set).report_postmaster_not_running) {
        if (*set).exit_on_postmaster_death {
            proc_exit(1);
        }
        (*occurred_events).fd = PGINVALID_SOCKET;
        (*occurred_events).events = WL_POSTMASTER_DEATH as uint32;
        return 1;
    }

    /* Sleep */
    rc = kevent(
        (*set).kqueue_fd,
        null(),
        0,
        (*set).kqueue_ret_events,
        Min(nevents, (*set).nevents_space),
        timeout_p,
    );

    /* Check return code */
    if rc < 0 {
        /* EINTR is okay, otherwise complain */
        if *errno() != EINTR {
            write_volatile(&raw mut waiting, false as sig_atomic_t);
            ereport!(
                ERROR,
                errcode_for_socket_access(),
                errmsg!("%s() failed: %m", c"kevent".as_ptr())
            );
        }
        return 0;
    } else if rc == 0 {
        /* timeout exceeded */
        return -1;
    }

    /*
     * At least one event occurred, iterate over the returned kqueue events
     * until they're either all processed, or we've returned all the events
     * the caller desired.
     */
    cur_kqueue_event = (*set).kqueue_ret_events;
    while cur_kqueue_event < (*set).kqueue_ret_events.add(rc as usize) && returned_events < nevents
    {
        /* kevent's udata points to the associated WaitEvent */
        cur_event = *AccessWaitEvent(cur_kqueue_event);

        (*occurred_events).pos = (*cur_event).pos;
        (*occurred_events).user_data = (*cur_event).user_data;
        (*occurred_events).events = 0;

        /* (filter, an int16_t, and flags, an unsigned short, are promoted to
         * int; fflags is an unsigned int, as NOTE_EXIT is) */
        if (*cur_event).events == WL_LATCH_SET as uint32
            && (*cur_kqueue_event).filter as c_int == EVFILT_SIGNAL
        {
            if !(*set).latch.is_null()
                && (*(*set).latch).maybe_sleeping != 0
                && (*(*set).latch).is_set != 0
            {
                (*occurred_events).fd = PGINVALID_SOCKET;
                (*occurred_events).events = WL_LATCH_SET as uint32;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        } else if (*cur_event).events == WL_POSTMASTER_DEATH as uint32
            && (*cur_kqueue_event).filter as c_int == EVFILT_PROC
            && ((*cur_kqueue_event).fflags & NOTE_EXIT) != 0
        {
            /*
             * The kernel will tell this kqueue object only once about the
             * exit of the postmaster, so let's remember that for next time so
             * that we provide level-triggered semantics.
             */
            (*set).report_postmaster_not_running = true;

            if (*set).exit_on_postmaster_death {
                proc_exit(1);
            }
            (*occurred_events).fd = PGINVALID_SOCKET;
            (*occurred_events).events = WL_POSTMASTER_DEATH as uint32;
            occurred_events = occurred_events.add(1);
            returned_events += 1;
        } else if (*cur_event).events
            & (WL_SOCKET_READABLE | WL_SOCKET_WRITEABLE | WL_SOCKET_CLOSED) as uint32
            != 0
        {
            Assert!((*cur_event).fd >= 0);

            if ((*cur_event).events & WL_SOCKET_READABLE as uint32 != 0)
                && ((*cur_kqueue_event).filter as c_int == EVFILT_READ)
            {
                /* readable, or EOF */
                (*occurred_events).events |= WL_SOCKET_READABLE as uint32;
            }

            if ((*cur_event).events & WL_SOCKET_CLOSED as uint32 != 0)
                && ((*cur_kqueue_event).filter as c_int == EVFILT_READ)
                && ((*cur_kqueue_event).flags as c_int & EV_EOF != 0)
            {
                /* the remote peer has shut down */
                (*occurred_events).events |= WL_SOCKET_CLOSED as uint32;
            }

            if ((*cur_event).events & WL_SOCKET_WRITEABLE as uint32 != 0)
                && ((*cur_kqueue_event).filter as c_int == EVFILT_WRITE)
            {
                /* writable, or EOF */
                (*occurred_events).events |= WL_SOCKET_WRITEABLE as uint32;
            }

            if (*occurred_events).events != 0 {
                (*occurred_events).fd = (*cur_event).fd;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        }
        cur_kqueue_event = cur_kqueue_event.add(1);
    }

    returned_events
}

/*
 * Wait using poll(2).
 *
 * This allows to receive readiness notifications for several events at once,
 * but requires iterating through all of set->pollfds.
 */
#[cfg(all(not(WAIT_USE_EPOLL), not(WAIT_USE_KQUEUE), WAIT_USE_POLL))]
#[inline]
unsafe fn WaitEventSetWaitBlock(
    set: *mut WaitEventSet,
    cur_timeout: c_int,
    mut occurred_events: *mut WaitEvent,
    nevents: c_int,
) -> c_int {
    pg_func!(WaitEventSetWaitBlock);
    let mut returned_events: c_int = 0;
    let rc: c_int;
    let mut cur_event: *mut WaitEvent;
    let mut cur_pollfd: *mut pollfd;

    /* Sleep */
    /* (nevents, an int, converted to nfds_t, whose type differs by
     * platform) */
    rc = poll((*set).pollfds, (*set).nevents as _, cur_timeout);

    /* Check return code */
    if rc < 0 {
        /* EINTR is okay, otherwise complain */
        if *errno() != EINTR {
            write_volatile(&raw mut waiting, false as sig_atomic_t);
            ereport!(
                ERROR,
                errcode_for_socket_access(),
                errmsg!("%s() failed: %m", c"poll".as_ptr())
            );
        }
        return 0;
    } else if rc == 0 {
        /* timeout exceeded */
        return -1;
    }

    /* (the for statement's step, cur_event++ and cur_pollfd++, is done at
     * the end of the body and before the continue) */
    cur_event = (*set).events;
    cur_pollfd = (*set).pollfds;
    while cur_event < (*set).events.add((*set).nevents as usize) && returned_events < nevents {
        /* no activity on this FD, skip */
        if (*cur_pollfd).revents == 0 {
            cur_event = cur_event.add(1);
            cur_pollfd = cur_pollfd.add(1);
            continue;
        }

        (*occurred_events).pos = (*cur_event).pos;
        (*occurred_events).user_data = (*cur_event).user_data;
        (*occurred_events).events = 0;

        /* (revents, a short, is promoted to int) */
        if (*cur_event).events == WL_LATCH_SET as uint32
            && ((*cur_pollfd).revents as c_int & (POLLIN | POLLHUP | POLLERR | POLLNVAL) != 0)
        {
            /* There's data in the self-pipe, clear it. */
            drain();

            if !(*set).latch.is_null()
                && (*(*set).latch).maybe_sleeping != 0
                && (*(*set).latch).is_set != 0
            {
                (*occurred_events).fd = PGINVALID_SOCKET;
                (*occurred_events).events = WL_LATCH_SET as uint32;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        } else if (*cur_event).events == WL_POSTMASTER_DEATH as uint32
            && ((*cur_pollfd).revents as c_int & (POLLIN | POLLHUP | POLLERR | POLLNVAL) != 0)
        {
            /*
             * We expect a POLLHUP when the remote end is closed, but because
             * we don't expect the pipe to become readable or to have any
             * errors either, treat those cases as postmaster death, too.
             *
             * Be paranoid about a spurious event signaling the postmaster as
             * being dead.  There have been reports about that happening with
             * older primitives (select(2) to be specific), and a spurious
             * WL_POSTMASTER_DEATH event would be painful.  Re-checking
             * doesn't cost much.
             */
            if !PostmasterIsAliveInternal() {
                if (*set).exit_on_postmaster_death {
                    proc_exit(1);
                }
                (*occurred_events).fd = PGINVALID_SOCKET;
                (*occurred_events).events = WL_POSTMASTER_DEATH as uint32;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        } else if (*cur_event).events
            & (WL_SOCKET_READABLE | WL_SOCKET_WRITEABLE | WL_SOCKET_CLOSED) as uint32
            != 0
        {
            let errflags: c_int = POLLHUP | POLLERR | POLLNVAL;

            Assert!((*cur_event).fd >= PGINVALID_SOCKET);

            if ((*cur_event).events & WL_SOCKET_READABLE as uint32 != 0)
                && ((*cur_pollfd).revents as c_int & (POLLIN | errflags) != 0)
            {
                /* data available in socket, or EOF */
                (*occurred_events).events |= WL_SOCKET_READABLE as uint32;
            }

            if ((*cur_event).events & WL_SOCKET_WRITEABLE as uint32 != 0)
                && ((*cur_pollfd).revents as c_int & (POLLOUT | errflags) != 0)
            {
                /* writeable, or EOF */
                (*occurred_events).events |= WL_SOCKET_WRITEABLE as uint32;
            }

            #[cfg(POLLRDHUP)]
            {
                if ((*cur_event).events & WL_SOCKET_CLOSED as uint32 != 0)
                    && ((*cur_pollfd).revents as c_int & (POLLRDHUP | errflags) != 0)
                {
                    /* remote peer closed, or error */
                    (*occurred_events).events |= WL_SOCKET_CLOSED as uint32;
                }
            }

            if (*occurred_events).events != 0 {
                (*occurred_events).fd = (*cur_event).fd;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        }
        cur_event = cur_event.add(1);
        cur_pollfd = cur_pollfd.add(1);
    }
    returned_events
}

/*
 * Wait using Windows' WaitForMultipleObjects().  Each call only "consumes" one
 * event, so we keep calling until we've filled up our output buffer to match
 * the behavior of the other implementations.
 *
 * https://blogs.msdn.microsoft.com/oldnewthing/20150409-00/?p=44273
 */
#[cfg(all(
    not(WAIT_USE_EPOLL),
    not(WAIT_USE_KQUEUE),
    not(WAIT_USE_POLL),
    WAIT_USE_WIN32
))]
#[inline]
unsafe fn WaitEventSetWaitBlock(
    set: *mut WaitEventSet,
    cur_timeout: c_int,
    mut occurred_events: *mut WaitEvent,
    nevents: c_int,
) -> c_int {
    pg_func!(WaitEventSetWaitBlock);
    let mut returned_events: c_int = 0;
    let mut rc: DWORD;
    let mut cur_event: *mut WaitEvent;

    /* Reset any wait events that need it */
    cur_event = (*set).events;
    while cur_event < (*set).events.add((*set).nevents as usize) {
        if (*cur_event).reset {
            WaitEventAdjustWin32(set, cur_event);
            (*cur_event).reset = false;
        }

        /*
         * We associate the socket with a new event handle for each
         * WaitEventSet.  FD_CLOSE is only generated once if the other end
         * closes gracefully.  Therefore we might miss the FD_CLOSE
         * notification, if it was delivered to another event after we stopped
         * waiting for it.  Close that race by peeking for EOF after setting
         * up this handle to receive notifications, and before entering the
         * sleep.
         *
         * XXX If we had one event handle for the lifetime of a socket, we
         * wouldn't need this.
         */
        if (*cur_event).events & WL_SOCKET_READABLE as uint32 != 0 {
            let mut c: c_char = 0; /* uninitialized in the C */
            let mut buf: WSABUF = zeroed(); /* uninitialized in the C */
            let mut received: DWORD = 0; /* uninitialized in the C */
            let mut flags: DWORD;

            buf.buf = &raw mut c;
            buf.len = 1;
            flags = MSG_PEEK as DWORD;
            if WSARecv(
                (*cur_event).fd,
                &raw mut buf,
                1,
                &raw mut received,
                &raw mut flags,
                null_mut(),
                None,
            ) == 0
            {
                (*occurred_events).pos = (*cur_event).pos;
                (*occurred_events).user_data = (*cur_event).user_data;
                (*occurred_events).events = WL_SOCKET_READABLE as uint32;
                (*occurred_events).fd = (*cur_event).fd;
                return 1;
            }
        }

        /*
         * Windows does not guarantee to log an FD_WRITE network event
         * indicating that more data can be sent unless the previous send()
         * failed with WSAEWOULDBLOCK.  While our caller might well have made
         * such a call, we cannot assume that here.  Therefore, if waiting for
         * write-ready, force the issue by doing a dummy send().  If the dummy
         * send() succeeds, assume that the socket is in fact write-ready, and
         * return immediately.  Also, if it fails with something other than
         * WSAEWOULDBLOCK, return a write-ready indication to let our caller
         * deal with the error condition.
         */
        if (*cur_event).events & WL_SOCKET_WRITEABLE as uint32 != 0 {
            let mut c: c_char = 0; /* uninitialized in the C */
            let mut buf: WSABUF = zeroed(); /* uninitialized in the C */
            let mut sent: DWORD = 0; /* uninitialized in the C */
            let r: c_int;

            buf.buf = &raw mut c;
            buf.len = 0;

            r = WSASend(
                (*cur_event).fd,
                &raw mut buf,
                1,
                &raw mut sent,
                0,
                null_mut(),
                None,
            );
            if r == 0 || WSAGetLastError() != WSAEWOULDBLOCK {
                (*occurred_events).pos = (*cur_event).pos;
                (*occurred_events).user_data = (*cur_event).user_data;
                (*occurred_events).events = WL_SOCKET_WRITEABLE as uint32;
                (*occurred_events).fd = (*cur_event).fd;
                return 1;
            }
        }
        cur_event = cur_event.add(1);
    }

    /*
     * Sleep.
     *
     * Need to wait for ->nevents + 1, because signal handle is in [0].
     */
    rc = WaitForMultipleObjects(
        ((*set).nevents + 1) as DWORD,
        (*set).handles,
        FALSE,
        cur_timeout as DWORD,
    );

    /* Check return code */
    if rc == WAIT_FAILED {
        elog!(
            ERROR,
            "WaitForMultipleObjects() failed: error code %lu",
            GetLastError()
        );
    } else if rc == WAIT_TIMEOUT {
        /* timeout exceeded */
        return -1;
    }

    if rc == WAIT_OBJECT_0 {
        /* Service newly-arrived signals */
        pgwin32_dispatch_queued_signals();
        return 0; /* retry */
    }

    /*
     * With an offset of one, due to the always present pgwin32_signal_event,
     * the handle offset directly corresponds to a wait event.
     */
    cur_event = (*set).events.add((rc - WAIT_OBJECT_0 - 1) as usize);

    loop {
        let next_pos: c_int;
        let count: c_int;

        (*occurred_events).pos = (*cur_event).pos;
        (*occurred_events).user_data = (*cur_event).user_data;
        (*occurred_events).events = 0;

        if (*cur_event).events == WL_LATCH_SET as uint32 {
            /*
             * We cannot use set->latch->event to reset the fired event if we
             * aren't waiting on this latch now.
             */
            if ResetEvent(*(*set).handles.add(((*cur_event).pos + 1) as usize)) == 0 {
                elog!(ERROR, "ResetEvent failed: error code %lu", GetLastError());
            }

            if !(*set).latch.is_null()
                && (*(*set).latch).maybe_sleeping != 0
                && (*(*set).latch).is_set != 0
            {
                (*occurred_events).fd = PGINVALID_SOCKET;
                (*occurred_events).events = WL_LATCH_SET as uint32;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        } else if (*cur_event).events == WL_POSTMASTER_DEATH as uint32 {
            /*
             * Postmaster apparently died.  Since the consequences of falsely
             * returning WL_POSTMASTER_DEATH could be pretty unpleasant, we
             * take the trouble to positively verify this with
             * PostmasterIsAlive(), even though there is no known reason to
             * think that the event could be falsely set on Windows.
             */
            if !PostmasterIsAliveInternal() {
                if (*set).exit_on_postmaster_death {
                    proc_exit(1);
                }
                (*occurred_events).fd = PGINVALID_SOCKET;
                (*occurred_events).events = WL_POSTMASTER_DEATH as uint32;
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        } else if (*cur_event).events & WL_SOCKET_MASK as uint32 != 0 {
            let mut resEvents: WSANETWORKEVENTS = zeroed(); /* uninitialized in the C */
            let handle: HANDLE = *(*set).handles.add(((*cur_event).pos + 1) as usize);

            Assert!((*cur_event).fd != 0);

            (*occurred_events).fd = (*cur_event).fd;

            ZeroMemory(
                &raw mut resEvents as *mut c_void,
                size_of::<WSANETWORKEVENTS>(),
            );
            if WSAEnumNetworkEvents((*cur_event).fd, handle, &raw mut resEvents) != 0 {
                elog!(
                    ERROR,
                    "failed to enumerate network events: error code %d",
                    WSAGetLastError()
                );
            }
            if ((*cur_event).events & WL_SOCKET_READABLE as uint32 != 0)
                && (resEvents.lNetworkEvents & FD_READ as c_long != 0)
            {
                /* data available in socket */
                (*occurred_events).events |= WL_SOCKET_READABLE as uint32;

                /*------
                 * WaitForMultipleObjects doesn't guarantee that a read event
                 * will be returned if the latch is set at the same time.  Even
                 * if it did, the caller might drop that event expecting it to
                 * reoccur on next call.  So, we must force the event to be
                 * reset if this WaitEventSet is used again in order to avoid
                 * an indefinite hang.
                 *
                 * Refer
                 * https://msdn.microsoft.com/en-us/library/windows/desktop/ms741576(v=vs.85).aspx
                 * for the behavior of socket events.
                 *------
                 */
                (*cur_event).reset = true;
            }
            if ((*cur_event).events & WL_SOCKET_WRITEABLE as uint32 != 0)
                && (resEvents.lNetworkEvents & FD_WRITE as c_long != 0)
            {
                /* writeable */
                (*occurred_events).events |= WL_SOCKET_WRITEABLE as uint32;
            }
            if ((*cur_event).events & WL_SOCKET_CONNECTED as uint32 != 0)
                && (resEvents.lNetworkEvents & FD_CONNECT as c_long != 0)
            {
                /* connected */
                (*occurred_events).events |= WL_SOCKET_CONNECTED as uint32;
            }
            if ((*cur_event).events & WL_SOCKET_ACCEPT as uint32 != 0)
                && (resEvents.lNetworkEvents & FD_ACCEPT as c_long != 0)
            {
                /* incoming connection could be accepted */
                (*occurred_events).events |= WL_SOCKET_ACCEPT as uint32;
            }
            if resEvents.lNetworkEvents & FD_CLOSE as c_long != 0 {
                /* EOF/error, so signal all caller-requested socket flags */
                (*occurred_events).events |= (*cur_event).events & WL_SOCKET_MASK as uint32;
            }

            if (*occurred_events).events != 0 {
                occurred_events = occurred_events.add(1);
                returned_events += 1;
            }
        }

        /* Is the output buffer full? */
        if returned_events == nevents {
            break;
        }

        /* Have we run out of possible events? */
        next_pos = (*cur_event).pos + 1;
        if next_pos == (*set).nevents {
            break;
        }

        /*
         * Poll the rest of the event handles in the array starting at
         * next_pos being careful to skip over the initial signal handle too.
         * This time we use a zero timeout.
         */
        count = (*set).nevents - next_pos;
        rc = WaitForMultipleObjects(
            count as DWORD,
            (*set).handles.add((1 + next_pos) as usize),
            false as BOOL,
            0,
        );

        /*
         * We don't distinguish between errors and WAIT_TIMEOUT here because
         * we already have events to report.
         */
        if rc < WAIT_OBJECT_0 || rc >= WAIT_OBJECT_0 + count as DWORD {
            break;
        }

        /* We have another event to decode. */
        cur_event = (*set)
            .events
            .add((next_pos as DWORD + (rc - WAIT_OBJECT_0)) as usize);
    }

    returned_events
}

/*
 * Return whether the current build options can report WL_SOCKET_CLOSED.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitEventSetCanReportClosed() -> bool {
    #[cfg(any(all(WAIT_USE_POLL, POLLRDHUP), WAIT_USE_EPOLL, WAIT_USE_KQUEUE))]
    {
        true
    }
    #[cfg(not(any(all(WAIT_USE_POLL, POLLRDHUP), WAIT_USE_EPOLL, WAIT_USE_KQUEUE)))]
    {
        false
    }
}

/*
 * Get the number of wait events registered in a given WaitEventSet.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetNumRegisteredWaitEvents(set: *mut pg_sys::WaitEventSet) -> c_int {
    let set: *mut WaitEventSet = set as *mut WaitEventSet;

    (*set).nevents
}

/*
 * SetLatch uses SIGURG to wake up the process waiting on the latch.
 *
 * Wake up WaitLatch, if we're waiting.
 */
/* (SIGNAL_ARGS: int postgres_signal_arg, const pg_signal_info *pg_siginfo) */
#[cfg(WAIT_USE_SELF_PIPE)]
#[allow(unused_variables)]
unsafe extern "C" fn latch_sigurg_handler(
    postgres_signal_arg: c_int,
    pg_siginfo: *const pg_signal_info,
) {
    if read_volatile(&raw const waiting) != 0 {
        sendSelfPipeByte();
    }
}

/* Send one byte to the self-pipe, to wake up WaitLatch */
#[cfg(WAIT_USE_SELF_PIPE)]
unsafe fn sendSelfPipeByte() {
    let mut rc: c_int;
    let dummy: c_char = 0;

    'retry: loop {
        /* (ssize_t to int, as the C's assignment converts it) */
        rc = write(selfpipe_writefd, (&raw const dummy) as *const c_void, 1) as c_int;
        if rc < 0 {
            /* If interrupted by signal, just retry */
            if *errno() == EINTR {
                continue 'retry;
            }

            /*
             * If the pipe is full, we don't need to retry, the data that's there
             * already is enough to wake up WaitLatch.
             */
            if *errno() == EAGAIN || *errno() == EWOULDBLOCK {
                return;
            }

            /*
             * Oops, the write() failed for some other reason. We might be in a
             * signal handler, so it's not safe to elog(). We have no choice but
             * silently ignore the error.
             */
            return;
        }
        break;
    }
}

/*
 * Read all available data from self-pipe or signalfd.
 *
 * Note: this is only called when waiting = true.  If it fails and doesn't
 * return, it must reset that flag first (though ideally, this will never
 * happen).
 */
#[cfg(any(WAIT_USE_SELF_PIPE, WAIT_USE_SIGNALFD))]
unsafe fn drain() {
    pg_func!(drain);
    let mut buf: [c_char; 1024] = [0; 1024]; /* uninitialized in the C */
    let mut rc: c_int;
    let fd: c_int;

    #[cfg(WAIT_USE_SELF_PIPE)]
    {
        fd = selfpipe_readfd;
    }
    #[cfg(not(WAIT_USE_SELF_PIPE))]
    {
        fd = signal_fd;
    }

    loop {
        /* (ssize_t to int, as the C's assignment converts it) */
        rc = read(
            fd,
            buf.as_mut_ptr() as *mut c_void,
            size_of::<[c_char; 1024]>(),
        ) as c_int;
        if rc < 0 {
            if *errno() == EAGAIN || *errno() == EWOULDBLOCK {
                break; /* the descriptor is empty */
            } else if *errno() == EINTR {
                continue; /* retry */
            } else {
                write_volatile(&raw mut waiting, false as sig_atomic_t);
                #[cfg(WAIT_USE_SELF_PIPE)]
                elog!(ERROR, "read() on self-pipe failed: %m");
                #[cfg(not(WAIT_USE_SELF_PIPE))]
                elog!(ERROR, "read() on signalfd failed: %m");
            }
        } else if rc == 0 {
            write_volatile(&raw mut waiting, false as sig_atomic_t);
            #[cfg(WAIT_USE_SELF_PIPE)]
            elog!(ERROR, "unexpected EOF on self-pipe");
            #[cfg(not(WAIT_USE_SELF_PIPE))]
            elog!(ERROR, "unexpected EOF on signalfd");
        } else if (rc as usize) < size_of::<[c_char; 1024]>() {
            /* (rc, positive here, compared as a size_t) */
            /* we successfully drained the pipe; no need to read() again */
            break;
        }
        /* else buffer wasn't big enough, so read again */
    }
}

unsafe extern "C" fn ResOwnerReleaseWaitEventSet(res: Datum) {
    let set: *mut WaitEventSet = DatumGetPointer(res) as *mut WaitEventSet;

    Assert!(!(*set).owner.is_null());
    (*set).owner = null_mut();
    FreeWaitEventSet(set as *mut pg_sys::WaitEventSet);
}

/*
 * Wake up my process if it's currently sleeping in WaitEventSetWaitBlock()
 *
 * NB: be sure to save and restore errno around it.  (That's standard practice
 * in most signal handlers, of course, but we used to omit it in handlers that
 * only set a flag.) XXX
 *
 * NB: this function is called from critical sections and signal handlers so
 * throwing an error is not a good idea.
 *
 * On Windows, Latch uses SetEvent directly and this is not used.
 */
#[cfg(not(windows))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WakeupMyProc() {
    #[cfg(WAIT_USE_SELF_PIPE)]
    {
        if read_volatile(&raw const waiting) != 0 {
            sendSelfPipeByte();
        }
    }
    #[cfg(not(WAIT_USE_SELF_PIPE))]
    {
        if read_volatile(&raw const waiting) != 0 {
            kill(MyProcPid, SIGURG);
        }
    }
}

/* Similar to WakeupMyProc, but wake up another process */
#[cfg(not(windows))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WakeupOtherProc(pid: c_int) {
    kill(pid, SIGURG);
}
