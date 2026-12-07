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
pub mod inet_net_ntop;
pub mod noblock;
pub mod path;
pub mod pg_getopt_ctx;
pub mod pg_localeconv_r;
pub mod pgcheckdir;
pub mod pgmkdirp;
pub mod pgsleep;
pub mod pgstrcasecmp;
pub mod pgstrsignal;
pub mod pqsignal;
pub mod qsort;
pub mod qsort_arg;
pub mod quotes;
pub mod snprintf;
pub mod strerror;
pub mod tar;
