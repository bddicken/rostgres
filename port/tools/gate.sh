#!/bin/sh
# The checks a segment must pass before it is committed.
#
# usage: port/tools/gate.sh [--quick]
#
# In order, stopping at the first failure:
#   1. formatting and lints
#   2. build and install (the link step catches a ported function whose C
#      file is still in the build, and a deleted C file with no port;
#      shared-c-check, before postgres is linked, does the same for a file
#      whose C stays for the frontend programs: port/RULES.md section 13)
#   3. no ported file uses a macro constant whose C type bindgen lost,
#      every PG_TRY block has the shape port/RULES.md gives, and every
#      loadable module built from Rust exports what its exports.txt and
#      the 19.0 module do (port/RULES.md section 12)
#   4. wire-level replay of the regression suite against the oracle
#   5. the behavior suite: our scenario tests, oracle against this tree
#   6. every upstream test suite        (skipped with --quick)
#   7. ledger and queue regenerated, and port/shared-c.tsv held against the C files
set -eu

top=$(cd "$(dirname "$0")/../.." && pwd)
cd "$top"
quick=false
[ "${1:-}" = --quick ] && quick=true

step() { printf '\n== %s ==\n' "$1"; }

step "format and lints"
cargo fmt --all --check
# #[rustfmt::skip] on a `mod` line of a crate.rs (a cfg too long for one
# line otherwise) keeps cargo fmt out of that module's file: check those
# files by name (port/RULES.md, section 2).
rustfmt --edition 2024 --check src/port/pg_crc32c_sb8.rs
# Rust that generator scripts write into the build directory (port/RULES.md
# section 4) must exist before any cargo run against it.
ninja -C build src/include/generated-backend-headers-stamp.h \
	src/pl/plpgsql/src/pl_gram.h src/pl/plpgsql/src/plerrcodes.h src/pl/plpgsql/src/plerrcodes.rs \
	src/pl/plpgsql/src/pl_reserved_kwlist_d.rs src/pl/plpgsql/src/pl_unreserved_kwlist_d.rs \
	src/common/kwlist_d.rs \
	>build/generated.log 2>&1 || { tail -20 build/generated.log; exit 1; }
# A module with a text domain of its own (plpgsql) has its own
# error-reporting macros; one taken from pg_sys would report under the
# server's domain (port/RULES.md, section 12, "A module's own header").
# Comment lines are excluded.
m4re='pg_sys::(ereport|elog|errsave|ereturn|errcontext|GUC_check_err(msg|detail|hint))([^A-Za-z0-9_]|$)|use (::)?pg_sys::\{([^}]*[^A-Za-z0-9_])?(ereport|elog|errsave|ereturn|errcontext|GUC_check_err(msg|detail|hint))([^A-Za-z0-9_]|$)'
if git grep -nE "$m4re" -- 'src/pl/*.rs' | grep -vE '^[^:]+:[0-9]+:[[:space:]]*(//|/\*|\*([[:space:]]|$))'; then
	echo "a TEXTDOMAIN macro taken from pg_sys in src/pl (use crate::plpgsql's)"; exit 1
fi
PG_BUILD_DIR=$top/build cargo clippy --quiet --offline --workspace -- -D warnings

step "build and install"
ninja -C build >build/build.log 2>&1 || { tail -40 build/build.log; exit 1; }
ninja -C build install >build/install.log 2>&1 || { tail -20 build/install.log; exit 1; }

step "constants whose C type bindgen lost"
python3 port/tools/const-audit.py
python3 port/tools/try-audit.py

step "symbols of the modules built from Rust"
sh port/tools/module-symbols.sh build/install

step "regression replay against the oracle"
compat/run-regress.sh

step "behavior suite against the oracle"
compat/run-behavior.sh >build/behavior.log 2>&1 || {
	grep -E '^(DIFFERENT|INVALID) ' build/behavior.log | head -20
	tail -5 build/behavior.log
	exit 1
}
tail -1 build/behavior.log

if ! $quick; then
	step "upstream test suites"
	port/tools/shm-clean.sh
	meson test -C build --print-errorlogs --num-processes 10 >build/test.log 2>&1 || {
		grep -E ' (FAIL|ERROR|TIMEOUT) ' build/test.log | head -20
		tail -8 build/test.log
		exit 1
	}
	grep -E '^(Ok|Fail|Skipped|Timeout):' build/test.log
fi

step "ledger and queue"
python3 port/tools/ledger.py >build/ledger.log || { grep -E '^(MISSING|SHARED):' build/ledger.log; exit 1; }
python3 port/tools/queue.py | tail -1
echo
echo "gate passed"
