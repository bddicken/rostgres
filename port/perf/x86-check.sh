#!/bin/sh
# Differential test of the byte-scanning routines of the performance work
# (port/perf/x86-check/src/main.rs) on this machine and on x86-64.
#
# Builds the test for the host and runs it (NEON on arm64, SSE2 on x86-64),
# then, on an arm64 machine, builds it for x86-64 and runs that too, by the
# first of these that works:
#   - Rosetta 2 on macOS (`arch -x86_64`), with x86_64-apple-darwin;
#   - Docker with binfmt emulation of amd64 (colima's default, Docker
#     Desktop's), with a static x86_64-unknown-linux-musl binary run in
#     $X86_CHECK_IMAGE (default alpine:latest, which need not be amd64:
#     the binary is static and the kernel hands it to the emulator).
# Exits non-zero on the first difference, or if x86-64 could not be run
# (X86_CHECK_NATIVE_ONLY=1 skips it).
#
# The Rust toolchain must have the x86-64 standard library: with rustup,
# `rustup target add x86_64-unknown-linux-musl` (or x86_64-apple-darwin).
# CARGO names the cargo to use, RUSTUP_TOOLCHAIN the toolchain of a rustup
# cargo (a Homebrew rustc has only the host target).  X86_CHECK_EXTRA
# names further musl targets to run the same way through Docker, e.g.
# i686-unknown-linux-musl, which has no SIMD in simd.rs and so runs its
# portable (USE_NO_SIMD) branches, with a 32-bit usize.  Arguments are
# passed on to the test (the number of random inputs, default 3000000).
#
# usage: port/perf/x86-check.sh [random-inputs]
set -eu

top=$(cd "$(dirname "$0")/../.." && pwd)
crate=$top/port/perf/x86-check
cargo=${CARGO:-cargo}
image=${X86_CHECK_IMAGE:-alpine:latest}
target_dir=$crate/target

build() { # build <target or "">
	if [ -n "$1" ]; then
		var=$(echo "$1" | tr 'a-z-' 'A-Z_')
		# a static binary linked by rustc's own lld: no C cross toolchain
		case $1 in
		*-linux-musl)
			env "CARGO_TARGET_${var}_LINKER=rust-lld" \
				"CARGO_TARGET_${var}_RUSTFLAGS=-C target-feature=+crt-static -C link-self-contained=yes" \
				"$cargo" build --quiet --offline --release --manifest-path "$crate/Cargo.toml" \
				--target-dir "$target_dir" --target "$1"
			;;
		*)
			"$cargo" build --quiet --offline --release --manifest-path "$crate/Cargo.toml" \
				--target-dir "$target_dir" --target "$1"
			;;
		esac
		echo "$target_dir/$1/release/x86_check"
	else
		"$cargo" build --quiet --offline --release --manifest-path "$crate/Cargo.toml" \
			--target-dir "$target_dir"
		echo "$target_dir/release/x86_check"
	fi
}

run_docker() { # run_docker <static linux binary> [args]
	bin=$1
	shift
	docker run --rm --cpus 1 -v "$(dirname "$bin"):/x86check:ro" "$image" \
		"/x86check/$(basename "$bin")" "$@"
}

echo "== host: $(uname -m)"
bin=$(build "")
"$bin" "$@"

if [ "${X86_CHECK_NATIVE_ONLY:-0}" = 1 ]; then
	exit 0
fi

case $(uname -m) in
x86_64 | amd64)
	# the host run above was the SSE2 path
	;;
*)
	if [ "$(uname -s)" = Darwin ] && arch -x86_64 /usr/bin/true 2>/dev/null; then
		echo "== x86_64-apple-darwin under Rosetta 2"
		bin=$(build x86_64-apple-darwin)
		arch -x86_64 "$bin" "$@"
	elif docker info >/dev/null 2>&1; then
		echo "== x86_64-unknown-linux-musl in Docker ($image, binfmt emulation)"
		bin=$(build x86_64-unknown-linux-musl)
		run_docker "$bin" "$@"
	else
		echo "x86-check.sh: no way to run x86-64 code here (no Rosetta 2, no Docker)" >&2
		exit 2
	fi
	;;
esac

for t in ${X86_CHECK_EXTRA:-}; do
	echo "== $t in Docker ($image)"
	bin=$(build "$t")
	run_docker "$bin" "$@"
done
