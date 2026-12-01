/*
 * wrapper.h
 *	  The backend headers that pg_sys generates Rust bindings for.
 *
 * Add a header here when a port needs a declaration from it.  Keep the list
 * sorted within each group, as in a C file's include block.
 */
#include "postgres.h"

#include "common/hashfn.h"
#include "fmgr.h"
#include "lib/bipartite_match.h"
#include "lib/bloomfilter.h"
#include "lib/dshash.h"
#include "lib/hyperloglog.h"
#include "lib/ilist.h"
#include "lib/integerset.h"
#include "lib/knapsack.h"
#include "lib/pairingheap.h"
#include "lib/rbtree.h"
#include "lib/stringinfo.h"
#include "libpq/pqformat.h"
#include "miscadmin.h"
#include "nodes/bitmapset.h"
#include "nodes/miscnodes.h"
#include "nodes/nodes.h"
#include "port/pg_bitutils.h"
#include "storage/lwlock.h"
#include "utils/builtins.h"
#include "utils/dsa.h"
#include "utils/elog.h"
#include "utils/memutils.h"
#include "utils/palloc.h"
#include "varatt.h"
