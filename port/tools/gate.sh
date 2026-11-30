#!/bin/sh
# The checks a segment must pass before it is committed.
#
# usage: port/tools/gate.sh [--quick]
#
# In order, stopping at the first failure:
#   1. formatting and lints
#   2. build and install (the link step catches a ported function whose C
#      file is still in the build, and a deleted C file with no port)
#   3. wire-level replay of the regression suite against the oracle
#   4. every upstream test suite        (skipped with --quick)
#   5. ledger and queue regenerated
set -eu

top=$(cd "$(dirname "$0")/../.." && pwd)
cd "$top"
quick=false
[ "${1:-}" = --quick ] && quick=true

step() { printf '\n== %s ==\n' "$1"; }

step "format and lints"
cargo fmt --all --check
PG_BUILD_DIR=$top/build cargo clippy --quiet --offline --workspace -- -D warnings

step "build and install"
ninja -C build >build/build.log 2>&1 || { tail -40 build/build.log; exit 1; }
ninja -C build install >build/install.log 2>&1 || { tail -20 build/install.log; exit 1; }

step "regression replay against the oracle"
compat/run-regress.sh

if ! $quick; then
	step "upstream test suites"
	meson test -C build --print-errorlogs --num-processes 10 >build/test.log 2>&1 || {
		grep -E ' (FAIL|ERROR|TIMEOUT) ' build/test.log | head -20
		tail -8 build/test.log
		exit 1
	}
	grep -E '^(Ok|Fail|Skipped|Timeout):' build/test.log
fi

step "ledger and queue"
python3 port/tools/ledger.py >/dev/null
python3 port/tools/queue.py | tail -1
echo
echo "gate passed"
