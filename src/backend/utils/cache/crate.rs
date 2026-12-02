//! src/backend/utils/cache: the catalog, relation and plan caches.
//!
//! One module per ported C file, with the same base name.

#![no_std]

pub mod attoptcache;
pub mod catcache;
pub mod evtcache;
pub mod funccache;
pub mod inval;
pub mod lsyscache;
pub mod partcache;
pub mod plancache;
pub mod relcache;
pub mod relfilenumbermap;
pub mod relmapper;
pub mod spccache;
pub mod syscache;
pub mod ts_cache;
pub mod typcache;
