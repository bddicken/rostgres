# Baseline: pristine PostgreSQL 19.0 on this configuration

What the oracle does on the development machine. A port is measured against
these numbers, not against "all green".

Configuration: `port/tools/pg-configure.sh` (debugoptimized, cassert,
injection points, TAP tests, ICU, OpenSSL, lz4, zstd; no LLVM, no NLS, no
PL/Perl, PL/Python or PL/Tcl).

## macOS 27.2, arm64 (Apple clang 21, 14 cores), 2026-11-30

| | |
|---|---|
| Compile, clean | 35 s |
| `meson test`, 10 processes | 396 tests in 224 s: 376 OK, 0 failed, 20 skipped |
| Core regression suite, serial, through the recording proxy | 243 tests, 309,177 protocol messages, under a minute |

The 20 skipped tests need opt-in or missing prerequisites and skip themselves:

- `ssl` (4), `ldap` (3), `ldap_password_func`, `xid_wraparound` (4),
  `oauth_validator` (2), `libpq/004_load_balance_dns`: need `PG_TEST_EXTRA`.
- `libpq/005_negotiate_encryption`, `authentication/005_sspi`,
  `test_saslprep/001_saslprep_ranges`: need features not in this build or
  platform.
- `psql/010_tab_completion`, `psql/030_pager`: need the Perl module `IO::Pty`.

Things to know when reproducing:

- Run tests with `port/tools/pg-test.sh <build-dir>`. On macOS the tree must
  be installed to its prefix before the tests can start anything.
- Do not pass `--no-rebuild` to `meson test`: the ecpg test programs are only
  built on demand, and the ecpg test fails without them.

## macOS 27.0.1, arm64 (Apple clang 21, 8 cores), second machine, 2026-11-30

| | |
|---|---|
| `meson test`, 8 processes | 396 tests in 230 s: 378 OK, 0 failed, 18 skipped |
| Core regression suite through the recording proxy | 243 tests, 309,177 protocol messages, identical between the oracle and this tree |

Two more tests run here than on the first machine: installing `IPC::Run` with
`cpan` also installed `IO::Pty`, so `psql/010_tab_completion` and
`psql/030_pager` no longer skip. The other 18 skips are the same.

Linux on this machine runs under colima (`brew install colima docker`,
`colima start --cpu 4 --memory 6`) instead of OrbStack. Pristine 19.0 in the
container, 4 processes, about 5 minutes: 372 OK, 6 failed, 20 skipped, the
same six failures as listed below.

## Linux arm64 in Docker (Debian trixie, clang 19, `port/docker`), 2026-11-30

| | |
|---|---|
| `meson test`, 8 processes | 398 tests in about 11 minutes: 372 OK, 6 failed, 20 skipped |

(Re-measured with a clean build after 44 files were ported and the C was
switched to `-ffp-contract=off`: the same 372, 6 and 20.)

Pristine 19.0 and this tree fail the same six tests, so the failures belong to
the container, not to either tree. Until the container is fixed, "passes on
Linux" means exactly these six fail and nothing else:

- `ecpg/001_ecpg_err_warn_msg`, `ecpg/002_ecpg_err_warn_msg_informix`: the
  tests write next to their sources, and `port/docker/test.sh` mounts the
  source tree read-only.
- `test_aio/001_aio`, `test_aio/003_initdb`, `test_aio/004_read_stream`: the
  ones that use `io_method = io_uring`. Docker's default seccomp profile is the
  likely cause; not confirmed.
- `recovery/017_shm`: exercises System V shared memory conflicts. Cause not
  investigated.

The io_uring tests matter: that code path is the reason Linux is a required
platform. Getting them to run is an open item (PLAN.md, section 12).
