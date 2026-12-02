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
#ifdef USE_SSL
PG_MANUAL_CFG(USE_SSL)
#endif
#ifdef HAVE_SETSID
PG_MANUAL_CFG(HAVE_SETSID)
#endif
#ifdef HAVE_GETRLIMIT
PG_MANUAL_CFG(HAVE_GETRLIMIT)
#endif

/*
 * storage/pmsignal.h derives USE_POSTMASTER_DEATH_SIGNAL from the system
 * headers it includes; it decides what PostmasterIsAlive() is.
 */
#include "storage/pmsignal.h"
#ifdef USE_POSTMASTER_DEATH_SIGNAL
PG_MANUAL_CFG(USE_POSTMASTER_DEATH_SIGNAL)
#endif

#endif							/* PG_SYS_MANUAL_CFGS_H */
