#!/bin/sh
# Configure a Postgres tree with the options every Rostgres build uses.
# The oracle (pristine REL_19_0) and the subject (this tree) must be
# configured identically, so both go through this script.
#
# usage: pg-configure.sh <source-dir> <build-dir> <install-prefix> [extra meson args]
set -eu

src=$1; build=$2; prefix=$3; shift 3

case "$(uname -s)" in
Darwin)
	brew=${HOMEBREW_PREFIX:-/opt/homebrew}
	PKG_CONFIG_PATH="$brew/opt/icu4c@79/lib/pkgconfig:$brew/opt/openssl@3/lib/pkgconfig:$brew/opt/readline/lib/pkgconfig:$brew/opt/lz4/lib/pkgconfig:$brew/opt/zstd/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
	export PKG_CONFIG_PATH
	# TAP tests need IPC::Run, which is installed for Homebrew's perl.
	perl_opt="-DPERL=$brew/bin/perl"
	;;
*)
	perl_opt=""
	;;
esac

# JIT and the non-PL/pgSQL procedural languages are out of scope for now
# (see PLAN.md section 1).  cassert and injection points are on because the
# test suites use them.
#
# -ffp-contract=off: C compilers may fuse a*b+c into one multiply-add where
# the CPU has the instruction (arm64 always, x86-64 only with -mfma), which
# changes the last bit of the result.  Rust never does.  Turning it off makes
# floating-point results the same in both languages and on both
# architectures, and equal to what a stock x86-64 build of Postgres computes.
exec meson setup "$build" "$src" \
	--prefix="$prefix" \
	-Dc_args=-ffp-contract=off \
	-Dbuildtype=debugoptimized \
	-Dcassert=true \
	-Dinjection_points=true \
	-Dtap_tests=enabled \
	-Dicu=enabled \
	-Dssl=openssl \
	-Dlz4=enabled \
	-Dzstd=enabled \
	-Dllvm=disabled \
	-Dplperl=disabled \
	-Dplpython=disabled \
	-Dpltcl=disabled \
	-Dnls=disabled \
	$perl_opt "$@"
