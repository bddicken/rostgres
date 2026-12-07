//! src/port: the server's build of the portability code it shares with
//! frontend programs.
//!
//! One module per ported C file, with the same base name.  Meson compiles
//! each C file of this directory three times: for the server
//! (libpgport_srv), for frontend programs (libpgport) and for shared
//! libraries (libpgport_shlib).  A ported file's C stays in the tree and is
//! still compiled for the two frontend variants; the server variant leaves
//! it out (pgport_sources_rust in src/port/meson.build) and links this
//! crate's port instead (port/DECISIONS.md, 3; port/shared-c.tsv).  A file
//! that Meson compiles only on some platforms or configurations (the
//! replacement functions, the CRC variants) is ported under the `cfg` that
//! selects it, so that the crate compiles it exactly where Meson would have
//! compiled the C.  The crate is named be_pgport because be_port is
//! src/backend/port.

#![no_std]

pub mod bsearch_arg;
pub mod chklocale;
#[cfg(not(HAVE_EXPLICIT_BZERO))]
pub mod explicit_bzero;
#[cfg(not(HAVE_GETPEEREID))]
pub mod getpeereid;
pub mod inet_net_ntop;
pub mod noblock;
pub mod path;
pub mod pg_bitutils;
#[cfg(any(USE_ARMV8_CRC32C, USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK))]
pub mod pg_crc32c_armv8;
#[cfg(any(USE_ARMV8_CRC32C, USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK))]
pub mod pg_crc32c_armv8_choose;
#[rustfmt::skip]
#[cfg(any(USE_SSE42_CRC32C_WITH_RUNTIME_CHECK, USE_ARMV8_CRC32C_WITH_RUNTIME_CHECK, USE_SLICING_BY_8_CRC32C))]
pub mod pg_crc32c_sb8;
pub mod pg_getopt_ctx;
pub mod pg_localeconv_r;
pub mod pg_numa;
pub mod pg_popcount_aarch64;
pub mod pg_strong_random;
pub mod pgcheckdir;
pub mod pgmkdirp;
pub mod pgsleep;
pub mod pgstrcasecmp;
pub mod pgstrsignal;
pub mod pqsignal;
#[cfg(all(not(windows), not(HAVE_PTHREAD_BARRIER_WAIT)))]
pub mod pthread_barrier_wait;
pub mod qsort;
pub mod qsort_arg;
pub mod quotes;
pub mod snprintf;
pub mod strerror;
pub mod tar;
#[cfg(not(HAVE_TIMINGSAFE_BCMP))]
pub mod timingsafe_bcmp;
