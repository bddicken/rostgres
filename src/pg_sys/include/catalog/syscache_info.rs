//! Twin of the data in catalog/syscache_info.h.
//!
//! That header is generated at build time by src/backend/catalog/genbki.pl
//! and lands in the build directory's src/include/catalog/.  It is not a
//! header in the usual sense: syscache.c includes it after defining
//! `struct cachedesc` and the macro `KEY(...)`, and it holds the
//! initializer
//!
//! ```c
//! static const struct cachedesc cacheinfo[] = {
//!     [AGGFNOID] = {
//!         AggregateRelationId,
//!         AggregateFnoidIndexId,
//!         KEY(Anum_pg_aggregate_aggfnoid),
//!         16
//!     },
//!     ...
//! };
//! ```
//!
//! src/pg_sys/build.rs reads the generated header and writes the same
//! initializer as the macro `syscache_info!()`, which syscache.rs expands
//! where syscache.c has the `#include`, after its own `struct cachedesc`.
//! The names in it are the header's, resolved against the bindings, so no
//! OID or attribute number is copied by hand.

include!(concat!(env!("OUT_DIR"), "/syscache_info.rs"));
