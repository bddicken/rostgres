#!/bin/sh
# Build a configured tree and run its test suites.
#
# usage: pg-test.sh <build-dir> [meson test arguments]
#
# On macOS the tree is installed to its prefix first.  The test programs find
# libpq through its install path, and System Integrity Protection removes the
# DYLD_LIBRARY_PATH override that would otherwise redirect them to the
# temporary installation.  Without the install step every test fails while
# starting initdb.
set -eu

build=$1; shift

ninja -C "$build"
if [ "$(uname -s)" = Darwin ]; then
	ninja -C "$build" install >"$build/install.log" 2>&1
fi

exec meson test -C "$build" --print-errorlogs "$@"
