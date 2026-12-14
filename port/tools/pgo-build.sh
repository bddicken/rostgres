#!/bin/sh
# Build and install a profile-guided (PGO) build of this tree: the Rust
# instrumented, trained, then rebuilt with the profile and thin LTO.
# Optional; nothing else builds this way.  port/perf/README.md,
# "Profile-guided optimisation", says what it trains on and what it gains.
#
# usage: port/tools/pgo-build.sh <source dir> <build dir> <install prefix> [meson options]
#
# 1. configures <build dir> with pg-configure.sh, without cassert and
#    injection points, -Drostgres_pgo=generate, and the meson options given
#    (a <build dir> already configured is reconfigured with them);
# 2. builds and installs the instrumented tree into <install prefix>;
# 3. runs the training workload (port/perf/pgo-train.sh, or $PGO_TRAIN)
#    against throwaway clusters, each process adding its counts to
#    <build dir>/pgo-raw/*.profraw at its exit;
# 4. merges them with the llvm-profdata of rustc's LLVM into
#    <build dir>/pgo.profdata, without the expression interpreter's step
#    functions (below);
# 5. reconfigures with -Drostgres_pgo=use and installs the optimized build
#    over the instrumented one.
#
# Environment: LLVM_PROFDATA (the llvm-profdata to use), PGO_TRAIN (the
# training script, called as <script> <build dir> <install prefix>),
# PGO_PROFILE (skip steps 2 to 4 and use this merged profile instead),
# JOBS (ninja -j, default 3).
#
# Only the Rust is instrumented and optimized with the profile; the C of
# the tree is built as always.  The profile only holds for the source it
# was trained on: after a change, run this again.
set -eu

if [ $# -lt 3 ]; then
	sed -n '2,/^set -eu/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//' >&2
	exit 2
fi
src=$(cd "$1" && pwd); build=$2; prefix=$3; shift 3
mkdir -p "$build"
build=$(cd "$build" && pwd)
case $prefix in /*) ;; *) prefix=$PWD/$prefix ;; esac
top=$(cd "$(dirname "$0")/../.." && pwd)
jobs=${JOBS:-3}
train=${PGO_TRAIN:-$top/port/perf/pgo-train.sh}
raw=$build/pgo-raw
profdata=$build/pgo.profdata

say() { printf 'pgo-build: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }
now() { date +%s; }

# The llvm-profdata of the LLVM that rustc uses: the raw profile's format
# is the runtime's (rustc's profiler_builtins), which changes with LLVM's
# major version.
find_profdata() {
	rustc=${RUSTC:-rustc}
	llvm=$("$rustc" -vV | sed -n 's/^LLVM version: //p')
	major=${llvm%%.*}
	[ -n "$major" ] || die "cannot read the LLVM version from $rustc -vV"
	host=$("$rustc" -vV | sed -n 's/^host: //p')
	sysroot=$("$rustc" --print sysroot)
	brew=${HOMEBREW_PREFIX:-}
	[ -n "$brew" ] || ! command -v brew >/dev/null 2>&1 || brew=$(brew --prefix)
	for cand in \
		${LLVM_PROFDATA:-} \
		"$sysroot/lib/rustlib/$host/bin/llvm-profdata" \
		${brew:+"$brew/opt/llvm@$major/bin/llvm-profdata"} \
		${brew:+"$brew/opt/llvm/bin/llvm-profdata"} \
		"/usr/lib/llvm-$major/bin/llvm-profdata" \
		"$(command -v "llvm-profdata-$major" 2>/dev/null || true)" \
		"$(command -v llvm-profdata 2>/dev/null || true)" \
		"$(xcrun --find llvm-profdata 2>/dev/null || true)"; do
		[ -n "$cand" ] && [ -x "$cand" ] || continue
		v=$("$cand" --version 2>/dev/null | sed -n 's/.*LLVM version \([0-9][0-9]*\)\..*/\1/p' | head -1)
		if [ "$v" = "$major" ]; then
			echo "$cand"
			return
		fi
		[ -z "${LLVM_PROFDATA:-}" ] || [ "$cand" != "$LLVM_PROFDATA" ] ||
			die "LLVM_PROFDATA=$LLVM_PROFDATA is LLVM ${v:-?}, rustc uses LLVM $llvm"
	done
	die "no llvm-profdata of LLVM $major (rustc's LLVM $llvm) found.  Install one:
  Homebrew:  brew install llvm@$major   (or llvm, if it is $major)
  rustup:    rustup component add llvm-tools
  Debian:    apt install llvm-$major
or set LLVM_PROFDATA to its path."
}

# The profiler runtime must be in rustc's standard library (rustup's and
# Homebrew's have it; a distribution's rustc may not).
sysroot=$("${RUSTC:-rustc}" --print sysroot)
host=$("${RUSTC:-rustc}" -vV | sed -n 's/^host: //p')
ls "$sysroot/lib/rustlib/$host/lib/"libprofiler_builtins-*.rlib >/dev/null 2>&1 ||
	die "rustc's standard library has no profiler_builtins (-Cprofile-generate needs it): $sysroot/lib/rustlib/$host/lib"

configure() {
	if [ -f "$build/build.ninja" ]; then
		meson configure "$build" "$@" >/dev/null
	else
		"$top/port/tools/pg-configure.sh" "$src" "$build" "$prefix" \
			-Dcassert=false -Dinjection_points=false "$@" >/dev/null
	fi
}

t_instr=0; t_train=0; t_final=0
if [ -z "${PGO_PROFILE:-}" ]; then
	profdata_bin=$(find_profdata)
	say "llvm-profdata: $profdata_bin"

	say "1/3: instrumented build into $prefix"
	t0=$(now)
	configure "$@" -Drostgres_pgo=generate -Drostgres_pgo_profile="$raw"
	ninja -C "$build" -j "$jobs" install >"$build/pgo-instrumented.log" 2>&1 ||
		die "the instrumented build failed: $build/pgo-instrumented.log"
	t_instr=$(($(now) - t0))

	say "2/3: training ($train)"
	t0=$(now)
	rm -rf "$raw"
	mkdir -p "$raw"
	# A pool of files per binary (%Nm), into which each process merges its
	# counts at exit, under a file lock: one set of files, not one per
	# process.  postgres and each module built from Rust get files of
	# their own.
	LLVM_PROFILE_FILE=$raw/%8m.profraw "$train" "$build" "$prefix" ||
		die "the training workload failed"
	t_train=$(($(now) - t0))
	ls "$raw"/*.profraw >/dev/null 2>&1 || die "training wrote no profile into $raw"
	"$profdata_bin" merge --failure-mode=all -o "$profdata.all" "$raw"/*.profraw
	say "profile: $profdata ($(du -sh "$raw" | cut -f1) of raw profiles merged)"
	rm -rf "$raw"
else
	profdata_bin=$(find_profdata)
	cp "$PGO_PROFILE" "$profdata.all"
fi
# The expression interpreter's step functions are left out of the
# profile, so that they are optimized as without it.  With their counts,
# the inliner takes hot callees into a step (ExecEvalParamExtern into
# CASE_EEOP_PARAM_EXTERN), whose locals then live in the step's frame, and
# the step's dispatch to the next one becomes a call instead of a jump: a
# frame per step (port/RULES.md, section 3; fn-address-check.py fails the
# build on it).
"$profdata_bin" merge --no-function='execExprInterp[0-9]+(CASE_|EEO_FUSED)' \
	-o "$profdata" "$profdata.all" >/dev/null
rm -f "$profdata.all"

say "3/3: optimized build into $prefix"
t0=$(now)
configure "$@" -Drostgres_pgo=use -Drostgres_pgo_profile="$profdata"
ninja -C "$build" -j "$jobs" install >"$build/pgo-optimized.log" 2>&1 ||
	die "the optimized build failed: $build/pgo-optimized.log"
t_final=$(($(now) - t0))
say "done: instrumented build ${t_instr} s, training ${t_train} s, optimized build ${t_final} s"
