/*
 * manual_cfgs.h
 *	  The symbols of pg_config_manual.h that make C code differ (MANUAL_CFGS
 *	  in build.rs).
 *
 * pg_config_manual.h derives some of its symbols from pg_config.h's:
 * MEMORY_CONTEXT_CHECKING and CLOBBER_FREED_MEMORY are defined in an
 * assert-enabled build (and the first also under USE_VALGRIND).  They change
 * struct layouts (MemoryChunk's requested_size) and what the headers declare
 * (SlabCheck() and friends, wipe_mem(), set_sentinel()), so a port carries
 * them as cfgs.  The test is made here, by the preprocessor on the headers
 * bindgen reads, exactly as the C sees them: one typedef for each symbol
 * that is defined, from which build.rs sets a cfg of the same name and
 * passes it on to the backend crates with the CONFIG_CFGS.
 */
#ifndef PG_SYS_MANUAL_CFGS_H
#define PG_SYS_MANUAL_CFGS_H

#define PG_MANUAL_CFG(sym) typedef int pg_manual_cfg__##sym;

#ifdef DEBUG_NODE_TESTS_ENABLED
PG_MANUAL_CFG(DEBUG_NODE_TESTS_ENABLED)
#endif
#ifdef MEMORY_CONTEXT_CHECKING
PG_MANUAL_CFG(MEMORY_CONTEXT_CHECKING)
#endif
#ifdef CLOBBER_FREED_MEMORY
PG_MANUAL_CFG(CLOBBER_FREED_MEMORY)
#endif
#ifdef EXEC_BACKEND
PG_MANUAL_CFG(EXEC_BACKEND)
#endif
#ifdef DISCARD_CACHES_ENABLED
PG_MANUAL_CFG(DISCARD_CACHES_ENABLED)
#endif
#ifdef USE_VALGRIND
PG_MANUAL_CFG(USE_VALGRIND)
#endif
#ifdef RANDOMIZE_ALLOCATED_MEMORY
PG_MANUAL_CFG(RANDOMIZE_ALLOCATED_MEMORY)
#endif
#ifdef FPM_EXTRA_ASSERTS
PG_MANUAL_CFG(FPM_EXTRA_ASSERTS)
#endif
#ifdef LOCK_DEBUG
PG_MANUAL_CFG(LOCK_DEBUG)
#endif
#ifdef USE_SSL
PG_MANUAL_CFG(USE_SSL)
#endif
#ifdef HAVE_SETSID
PG_MANUAL_CFG(HAVE_SETSID)
#endif
#ifdef HAVE_GETRLIMIT
PG_MANUAL_CFG(HAVE_GETRLIMIT)
#endif
#ifdef ENABLE_SSPI
PG_MANUAL_CFG(ENABLE_SSPI)
#endif
#ifdef USE_PREFETCH
PG_MANUAL_CFG(USE_PREFETCH)
#endif

/*
 * storage/pmsignal.h derives USE_POSTMASTER_DEATH_SIGNAL from the system
 * headers it includes; it decides what PostmasterIsAlive() is.
 */
#include "storage/pmsignal.h"
#ifdef USE_POSTMASTER_DEATH_SIGNAL
PG_MANUAL_CFG(USE_POSTMASTER_DEATH_SIGNAL)
#endif

/*
 * storage/ipc/pmsignal.c, under USE_POSTMASTER_DEATH_SIGNAL: the signal it
 * uses for postmaster death (#if defined(SIGINFO) / #elif defined(SIGPWR),
 * from <signal.h>) and the call that requests it (#if
 * defined(PR_SET_PDEATHSIG) / #elif defined(PROC_PDEATHSIG_CTL), from the
 * <sys/prctl.h> and <sys/procctl.h> that storage/pmsignal.h includes).
 */
#ifdef SIGINFO
PG_MANUAL_CFG(SIGINFO)
#endif
#ifdef SIGPWR
PG_MANUAL_CFG(SIGPWR)
#endif
#ifdef PR_SET_PDEATHSIG
PG_MANUAL_CFG(PR_SET_PDEATHSIG)
#endif
#ifdef PROC_PDEATHSIG_CTL
PG_MANUAL_CFG(PROC_PDEATHSIG_CTL)
#endif

/*
 * libpq/pqcomm.c tests the socket options of the system headers it
 * includes, which differ by platform: TCP_KEEPIDLE (Linux, the BSDs),
 * TCP_KEEPALIVE_THRESHOLD (Solaris), TCP_KEEPALIVE with __darwin__ (macOS;
 * port/darwin.h defines __darwin__), TCP_KEEPINTVL, TCP_KEEPCNT,
 * TCP_USER_TIMEOUT (Linux only), TCP_NODELAY, IPV6_V6ONLY, and on Windows
 * SIO_KEEPALIVE_VALS from <mstcpip.h>, which it includes there.
 */
#include <sys/socket.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#ifdef WIN32
#include <mstcpip.h>
#endif
#ifdef TCP_NODELAY
PG_MANUAL_CFG(TCP_NODELAY)
#endif
#ifdef IPV6_V6ONLY
PG_MANUAL_CFG(IPV6_V6ONLY)
#endif
#ifdef TCP_KEEPIDLE
PG_MANUAL_CFG(TCP_KEEPIDLE)
#endif
#ifdef TCP_KEEPALIVE_THRESHOLD
PG_MANUAL_CFG(TCP_KEEPALIVE_THRESHOLD)
#endif
#ifdef TCP_KEEPALIVE
PG_MANUAL_CFG(TCP_KEEPALIVE)
#endif
#ifdef __darwin__
PG_MANUAL_CFG(__darwin__)
#endif
#ifdef TCP_KEEPINTVL
PG_MANUAL_CFG(TCP_KEEPINTVL)
#endif
#ifdef TCP_KEEPCNT
PG_MANUAL_CFG(TCP_KEEPCNT)
#endif
#ifdef TCP_USER_TIMEOUT
PG_MANUAL_CFG(TCP_USER_TIMEOUT)
#endif
#ifdef SIO_KEEPALIVE_VALS
PG_MANUAL_CFG(SIO_KEEPALIVE_VALS)
#endif

/* libpq/pqsignal.c: <signal.h> comes from c.h */
#ifdef SIGTRAP
PG_MANUAL_CFG(SIGTRAP)
#endif
#ifdef SIGABRT
PG_MANUAL_CFG(SIGABRT)
#endif
#ifdef SIGILL
PG_MANUAL_CFG(SIGILL)
#endif
#ifdef SIGFPE
PG_MANUAL_CFG(SIGFPE)
#endif
#ifdef SIGSEGV
PG_MANUAL_CFG(SIGSEGV)
#endif
#ifdef SIGBUS
PG_MANUAL_CFG(SIGBUS)
#endif
#ifdef SIGSYS
PG_MANUAL_CFG(SIGSYS)
#endif
#ifdef SIGCONT
PG_MANUAL_CFG(SIGCONT)
#endif
#ifdef SIGQUIT
PG_MANUAL_CFG(SIGQUIT)
#endif
#ifdef SIGTERM
PG_MANUAL_CFG(SIGTERM)
#endif
#ifdef SIGALRM
PG_MANUAL_CFG(SIGALRM)
#endif

/*
 * libpq/ifaddr.c, under the same conditions as its last two versions of
 * pg_foreach_ifaddr() and with the headers it includes there.
 */
#if !defined(WIN32) && !HAVE_GETIFADDRS
#include <sys/ioctl.h>
#include <net/if.h>
#ifdef SIOCGIFCONF
PG_MANUAL_CFG(SIOCGIFCONF)
#endif
#ifdef _SIZEOF_ADDR_IFREQ
PG_MANUAL_CFG(_SIZEOF_ADDR_IFREQ)
#endif
#endif

/*
 * postmaster/postmaster.c ignores SIGTTIN, SIGTTOU and SIGXFSZ under #ifdef:
 * <signal.h> (from c.h) defines them everywhere but on Windows.
 */
#include <signal.h>
#ifdef SIGTTIN
PG_MANUAL_CFG(SIGTTIN)
#endif
#ifdef SIGTTOU
PG_MANUAL_CFG(SIGTTOU)
#endif
#ifdef SIGXFSZ
PG_MANUAL_CFG(SIGXFSZ)
#endif

/*
 * port/sysv_sema.c and port/sysv_shmem.c, with the system headers they
 * include: EIDRM; EAGAIN and EWOULDBLOCK (PGSemaphoreTryLock()); Linux's
 * huge-page mmap() flags; HAVE_LINUX_EIDRM_BUG, which port/linux.h defines
 * (pg_config_os.h, from c.h); and the compilers' __linux__ and __CYGWIN__.
 * <sys/mman.h> must come before portability/mem.h (wrapper.h), which
 * defines MAP_ANONYMOUS and MAP_HASSEMAPHORE only where the system has none,
 * as it does in sysv_shmem.c.
 */
#ifndef WIN32
#include <errno.h>
#include <sys/ipc.h>
#include <sys/mman.h>
#include <sys/sem.h>
#include <sys/shm.h>
#endif
#ifdef EIDRM
PG_MANUAL_CFG(EIDRM)
#endif
#ifdef EAGAIN
PG_MANUAL_CFG(EAGAIN)
#endif
#ifdef EWOULDBLOCK
PG_MANUAL_CFG(EWOULDBLOCK)
#endif
#ifdef MAP_HUGETLB
PG_MANUAL_CFG(MAP_HUGETLB)
#endif
#ifdef MAP_HUGE_MASK
PG_MANUAL_CFG(MAP_HUGE_MASK)
#endif
#ifdef MAP_HUGE_SHIFT
PG_MANUAL_CFG(MAP_HUGE_SHIFT)
#endif
#ifdef HAVE_LINUX_EIDRM_BUG
PG_MANUAL_CFG(HAVE_LINUX_EIDRM_BUG)
#endif
#ifdef __linux__
PG_MANUAL_CFG(__linux__)
#endif
#ifdef __CYGWIN__
PG_MANUAL_CFG(__CYGWIN__)
#endif

/*
 * storage/file/fd.c and storage/fd.h: the headers fd.c includes, and the
 * symbols it and fd.h test with #if defined().  USE_POSIX_FADVISE is
 * pg_config_manual.h's, HAVE_FSYNC_WRITETHROUGH port/darwin.h's (both come
 * with c.h), PG_O_DIRECT_USE_F_NOCACHE fd.h's; the rest are the system
 * headers' (O_DIRECT: see below).
 */
#ifndef WIN32
#include <sys/mman.h>
#endif
#include <fcntl.h>
#include "storage/fd.h"
#ifdef USE_POSIX_FADVISE
PG_MANUAL_CFG(USE_POSIX_FADVISE)
#endif
#ifdef HAVE_FSYNC_WRITETHROUGH
PG_MANUAL_CFG(HAVE_FSYNC_WRITETHROUGH)
#endif
#ifdef PG_O_DIRECT_USE_F_NOCACHE
PG_MANUAL_CFG(PG_O_DIRECT_USE_F_NOCACHE)
#endif
#ifdef POSIX_FADV_DONTNEED
PG_MANUAL_CFG(POSIX_FADV_DONTNEED)
#endif
#ifdef POSIX_FADV_WILLNEED
PG_MANUAL_CFG(POSIX_FADV_WILLNEED)
#endif
#ifdef MS_ASYNC
PG_MANUAL_CFG(MS_ASYNC)
#endif
#ifdef F_FULLFSYNC
PG_MANUAL_CFG(F_FULLFSYNC)
#endif
#ifdef F_NOCACHE
PG_MANUAL_CFG(F_NOCACHE)
#endif
/*
 * glibc defines O_DIRECT under _GNU_SOURCE, which Meson gives the C on Linux
 * and build.rs gives bindgen.
 */
#if defined(O_DIRECT)
PG_MANUAL_CFG(O_DIRECT)
#endif

/*
 * access/transam/xlog.c (wal_sync_method_options) tests these with #ifdef:
 * <fcntl.h>'s (included above).
 */
#ifdef O_SYNC
PG_MANUAL_CFG(O_SYNC)
#endif
#ifdef O_DSYNC
PG_MANUAL_CFG(O_DSYNC)
#endif

/*
 * storage/file/copydir.c: clone_file() tests COPYFILE_CLONE_FORCE (with
 * HAVE_COPYFILE, a CONFIG_CFGS symbol), which <copyfile.h> defines; the C
 * includes that header under HAVE_COPYFILE_H.  macOS only.
 */
#ifdef HAVE_COPYFILE_H
#include <copyfile.h>
#endif
#ifdef COPYFILE_CLONE_FORCE
PG_MANUAL_CFG(COPYFILE_CLONE_FORCE)
#endif

/*
 * storage/dsm_impl.h chooses the implementations of dynamic shared memory
 * from WIN32 and HAVE_SHM_OPEN (port.h); storage/ipc/dsm_impl.c compiles
 * each under its symbol.
 */
#include "storage/dsm_impl.h"
#ifdef USE_DSM_POSIX
PG_MANUAL_CFG(USE_DSM_POSIX)
#endif
#ifdef USE_DSM_SYSV
PG_MANUAL_CFG(USE_DSM_SYSV)
#endif
#ifdef USE_DSM_WINDOWS
PG_MANUAL_CFG(USE_DSM_WINDOWS)
#endif
#ifdef USE_DSM_MMAP
PG_MANUAL_CFG(USE_DSM_MMAP)
#endif

/*
 * storage/ipc/waiteventset.c chooses its wait primitive (WAIT_USE_EPOLL,
 * WAIT_USE_KQUEUE, WAIT_USE_POLL, WAIT_USE_WIN32) and its latch wake-up
 * (WAIT_USE_SIGNALFD, WAIT_USE_SELF_PIPE) with two #if blocks of its own,
 * from pg_config.h's HAVE_SYS_EPOLL_H, HAVE_KQUEUE and HAVE_SYS_SIGNALFD_H
 * and port.h's HAVE_POLL (defined everywhere but Windows).  This is the one
 * place the choice is made for the Rust: the two blocks below are the C's,
 * unchanged, and each symbol they leave defined is reported.  The C says a
 * developer may choose by hand by defining a symbol "somewhere before this
 * block"; for the Rust that is here, before the blocks.  The headers are
 * those waiteventset.c includes, under the same #ifdefs, so that POLLRDHUP
 * is tested as the C sees it.
 */
#ifdef HAVE_SYS_EPOLL_H
#include <sys/epoll.h>
#endif
#ifdef HAVE_SYS_EVENT_H
#include <sys/event.h>
#endif
#ifdef HAVE_SYS_SIGNALFD_H
#include <sys/signalfd.h>
#endif
#ifdef HAVE_POLL_H
#include <poll.h>
#endif

#if defined(WAIT_USE_EPOLL) || defined(WAIT_USE_POLL) || \
	defined(WAIT_USE_KQUEUE) || defined(WAIT_USE_WIN32)
/* don't overwrite manual choice */
#elif defined(HAVE_SYS_EPOLL_H)
#define WAIT_USE_EPOLL
#elif defined(HAVE_KQUEUE)
#define WAIT_USE_KQUEUE
#elif defined(HAVE_POLL)
#define WAIT_USE_POLL
#elif WIN32
#define WAIT_USE_WIN32
#else
#error "no wait set implementation available"
#endif

#if defined(WAIT_USE_POLL) || defined(WAIT_USE_EPOLL)
#if defined(WAIT_USE_SELF_PIPE) || defined(WAIT_USE_SIGNALFD)
/* don't overwrite manual choice */
#elif defined(WAIT_USE_EPOLL) && defined(HAVE_SYS_SIGNALFD_H)
#define WAIT_USE_SIGNALFD
#else
#define WAIT_USE_SELF_PIPE
#endif
#endif

#ifdef WAIT_USE_EPOLL
PG_MANUAL_CFG(WAIT_USE_EPOLL)
#endif
#ifdef WAIT_USE_KQUEUE
PG_MANUAL_CFG(WAIT_USE_KQUEUE)
#endif
#ifdef WAIT_USE_POLL
PG_MANUAL_CFG(WAIT_USE_POLL)
#endif
#ifdef WAIT_USE_WIN32
PG_MANUAL_CFG(WAIT_USE_WIN32)
#endif
#ifdef WAIT_USE_SIGNALFD
PG_MANUAL_CFG(WAIT_USE_SIGNALFD)
#endif
#ifdef WAIT_USE_SELF_PIPE
PG_MANUAL_CFG(WAIT_USE_SELF_PIPE)
#endif

/*
 * glibc's <poll.h> defines POLLRDHUP under _GNU_SOURCE, which Meson gives
 * the C on Linux and build.rs gives bindgen.
 */
#if defined(POLLRDHUP)
PG_MANUAL_CFG(POLLRDHUP)
#endif


/* added by x1 */
/*
 * port/posix_sema.c: <semaphore.h>'s SEM_FAILED, which the named-semaphore
 * code tests with #ifdef.  The header is included under the condition that
 * compiles posix_sema.c (src/backend/port/meson.build).
 */
#if defined(USE_UNNAMED_POSIX_SEMAPHORES) || defined(USE_NAMED_POSIX_SEMAPHORES)
#include <semaphore.h>
#ifdef SEM_FAILED
PG_MANUAL_CFG(SEM_FAILED)
#endif
#endif

/*
 * storage/aio/method_io_uring.c: <liburing.h>'s IORING_SETUP_NO_MMAP, which
 * the file tests with #if defined().  The header is included under the
 * C's condition, IOMETHOD_IO_URING_ENABLED (storage/aio.h).
 */
#include "storage/aio.h"
#ifdef IOMETHOD_IO_URING_ENABLED
#include <liburing.h>
#ifdef IORING_SETUP_NO_MMAP
PG_MANUAL_CFG(IORING_SETUP_NO_MMAP)
#endif
#endif

/* added by pt1 */
/*
 * port/snprintf.c: "#if !HAVE_DECL_STRCHRNUL".  pg_config.h defines the
 * symbol as 0 or 1, so the C tests its value; the cfg is set where it is 1.
 */
#if HAVE_DECL_STRCHRNUL
PG_MANUAL_CFG(HAVE_DECL_STRCHRNUL)
#endif

/*
 * port/strerror.c, get_errno_symbol(): the <errno.h> codes it names only
 * where they are defined, and the three it names only where they differ
 * from another code it names.  Each test is the C's own #if; the last three
 * cfgs are named for the comparison.
 */
#ifdef EALREADY
PG_MANUAL_CFG(EALREADY)
#endif
#ifdef EBADMSG
PG_MANUAL_CFG(EBADMSG)
#endif
#ifdef ELOOP
PG_MANUAL_CFG(ELOOP)
#endif
#ifdef ENOTSUP
PG_MANUAL_CFG(ENOTSUP)
#endif
#ifdef EOVERFLOW
PG_MANUAL_CFG(EOVERFLOW)
#endif
#ifdef EROFS
PG_MANUAL_CFG(EROFS)
#endif
#ifdef ETXTBSY
PG_MANUAL_CFG(ETXTBSY)
#endif
#if defined(ENOTEMPTY) && (ENOTEMPTY != EEXIST) /* same code on AIX */
PG_MANUAL_CFG(ENOTEMPTY_NOT_EEXIST)
#endif
#if defined(EOPNOTSUPP) && (!defined(ENOTSUP) || (EOPNOTSUPP != ENOTSUP))
PG_MANUAL_CFG(EOPNOTSUPP_NOT_ENOTSUP)
#endif
#if defined(EWOULDBLOCK) && (!defined(EAGAIN) || (EWOULDBLOCK != EAGAIN))
PG_MANUAL_CFG(EWOULDBLOCK_NOT_EAGAIN)
#endif

/* added by pt3 */
/*
 * port/pqsignal.c: "#ifdef SA_NOCLDSTOP", from <signal.h> (c.h includes
 * it).  port/pg_localeconv_r.c: "#ifdef MON_THOUSANDS_SEP", from
 * <langinfo.h>, which the file includes #if !defined(WIN32); glibc defines
 * the symbol under __USE_GNU, and the file then defines
 * TRANSLATE_FROM_LANGINFO.
 */
#include <signal.h>
#ifdef SA_NOCLDSTOP
PG_MANUAL_CFG(SA_NOCLDSTOP)
#endif
#if !defined(WIN32)
#include <langinfo.h>
#endif
#ifdef MON_THOUSANDS_SEP
PG_MANUAL_CFG(MON_THOUSANDS_SEP)
#endif

/* added by pt2 */
/*
 * port/explicit_bzero.c: "#elif HAVE_DECL_MEMSET_S".  pg_config.h defines
 * the symbol as 0 or 1, so the C tests its value; the cfg is set where it
 * is 1.
 */
#if HAVE_DECL_MEMSET_S
PG_MANUAL_CFG(HAVE_DECL_MEMSET_S)
#endif

/*
 * port/getpeereid.c: "#if defined(SO_PEERCRED)" (Linux) and
 * "#elif defined(LOCAL_PEERCRED)" (Debian GNU/kFreeBSD), from the headers
 * the C includes, under its #ifdefs.  Not on Windows, which never compiles
 * the file.
 */
#ifndef WIN32
#include <sys/param.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#ifdef HAVE_UCRED_H
#include <ucred.h>
#endif
#ifdef HAVE_SYS_UCRED_H
#include <sys/ucred.h>
#endif
#ifdef SO_PEERCRED
PG_MANUAL_CFG(SO_PEERCRED)
#endif
#ifdef LOCAL_PEERCRED
PG_MANUAL_CFG(LOCAL_PEERCRED)
#endif
#endif

/*
 * port/pg_crc32c_armv8_choose.c: pg_pmull_available() tests
 * "defined(HWCAP_PMULL)", from <sys/auxv.h> (and <asm/hwcap.h> on an
 * ancient glibc), which the C includes under this #if, in a file that
 * Meson compiles only under the outer one: <asm/hwcap.h> exists only on
 * some CPUs, and this header is read on all of them.
 */
#if defined(USE_ARMV8_CRC32C) || defined(USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK)
#if defined(HAVE_ELF_AUX_INFO) || defined(HAVE_GETAUXVAL)
#include <sys/auxv.h>
#if defined(__linux__) && (defined(__aarch64__) ? !defined(HWCAP_CRC32) : !defined(HWCAP2_CRC32))
#include <asm/hwcap.h>
#endif
#endif
#endif
#ifdef HWCAP_PMULL
PG_MANUAL_CFG(HWCAP_PMULL)
#endif

#endif							/* PG_SYS_MANUAL_CFGS_H */
