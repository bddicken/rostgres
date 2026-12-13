#!/bin/sh
# Configure, build and test this tree on Linux, inside the rostgres-dev image.
#
# usage: port/docker/test.sh [SOURCE-DIR] [meson test arguments]
#
# SOURCE-DIR defaults to the top of this checkout.  Pass .oracle/src to get
# the pristine baseline on Linux.  The source tree is mounted read-only and
# everything is built in a named volume, so repeated runs are incremental.
set -eu

top=$(cd "$(dirname "$0")/../.." && pwd)
src=$top
if [ $# -gt 0 ] && [ -d "$1" ]; then
	src=$(cd "$1" && pwd)
	shift
fi

# One build volume per source tree.
volume=rostgres-build-$(printf '%s' "$src" | cksum | cut -d' ' -f1)

# ROSTGRES_DOCKER_ARGS: extra arguments for docker run, none by default.
# Docker's default seccomp profile refuses io_uring_setup(), so the tests
# that use io_method = io_uring fail under it;
# ROSTGRES_DOCKER_ARGS="--security-opt seccomp=unconfined" lets them run.
# shellcheck disable=SC2086
exec docker run --rm ${ROSTGRES_DOCKER_ARGS:-} \
	--volume "$src":/src:ro \
	--volume "$top/port/tools":/tools:ro \
	--volume "$volume":/work \
	rostgres-dev sh -euc '
		# Configure from scratch when there is no build yet, or when the
		# configure script has changed since this one was configured.
		sum=$(cksum </tools/pg-configure.sh)
		if [ ! -f /work/build/build.ninja ] || [ "$(cat /work/configured-with 2>/dev/null)" != "$sum" ]; then
			rm -rf /work/build
			/tools/pg-configure.sh /src /work/build /work/install
			echo "$sum" >/work/configured-with
		fi
		ninja -C /work/build
		exec meson test -C /work/build --print-errorlogs "$@"
	' sh "$@"
