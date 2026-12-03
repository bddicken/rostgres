# Resume point, 2026-12-03

A one-time note from the session that stopped on 2026-12-03 to the session
that continues. It holds only what `port/INSTRUCTIONS.md` does not. Read
`CLAUDE.md`, then `port/INSTRUCTIONS.md` from top to bottom, then
`port/RULES.md`, then this file. **Delete this file in the commit that lands
batch 36** (section 3 of the instructions carries the state from then on).

The owner paused the work on 2026-12-03 because the usage allowance was
nearly used up, and lifted the pause by starting the new session. Nothing
was running at the stop: no sub-agent, no gate, no Linux check.

## 1. Where things stand

- `phase-a` = `main` = `origin`, commit `6eaac7f5d2`, checkout clean.
  **624 of 898 C files** are Rust, 77% of the lines. That commit passed the
  gate and the Linux check.
- **Reviewed, ready to merge: 20 files** (batch 36, making 644): the ten
  files of `access/hash` and all ten of `access/brin`.
- **Ported, no reviewer yet: 24 files**: three of `access/spgist`, eleven
  of `access/gist` (two jobs), ten of `access/gin`.
- **Not started:** the other five `access/gin` files, `access/nbtree`, the
  rest of `access/*`, then `backup` and `replication`.

Every port tree below is pinned by a ref, so `git gc` cannot remove it:
`git for-each-ref refs/oxigres/pending`. Delete a ref once its tree is
merged and committed (`git update-ref -d refs/oxigres/pending/e21`).

| Job | Files | Port tree | Base tree | State |
|---|---|---|---|---|
| e21 | `brin_tuple.c`, `brin_revmap.c`, `brin_pageops.c`, `brin_xlog.c`, `brin_minmax.c`, `brin_inclusion.c`, `brin_bloom.c`, `brin_validate.c` | `f945d6f89c1f0bfbee81e7b692af0ddad4291c23` | `1609f671c68a085e022943812d4960915af8ca32` | reviewed |
| e22 | `brin.c`, `brin_minmax_multi.c` | `26158c61440386d5874c169d7f3e5067a71c3cea` | `1609f671c68a085e022943812d4960915af8ca32` | reviewed |
| e20 | `hash.c`, `hash_xlog.c`, `hashfunc.c`, `hashinsert.c`, `hashovfl.c`, `hashpage.c`, `hashsearch.c`, `hashsort.c`, `hashutil.c`, `hashvalidate.c` | `163fb74a4cd3c21eba8def2bf9ed289fa437e8fb` | `1534f511141e449e85121ba17697f64fafde8553` | reviewed |
| e24 | `spgdoinsert.c`, `spgscan.c`, `spgvacuum.c` | `1a599e639cc49ef06901d74ceba02f18c3c73b56` | `1609f671c68a085e022943812d4960915af8ca32` | needs a reviewer |
| e25 | `gistutil.c`, `gistxlog.c`, `gistscan.c`, `gistvacuum.c`, `gistvalidate.c`, `gistproc.c` | `0e0d628dc716441fe2b7545f9fa3d280b60d41c4` | `abcc2f2612c30e4afecffba035db84d75754e03d` | needs a reviewer |
| e26 | `gistsplit.c`, `gist.c`, `gistget.c`, `gistbuild.c`, `gistbuildbuffers.c` | `9ce7067c4107409a3d32d625d01172e349892f78` | `abcc2f2612c30e4afecffba035db84d75754e03d` | needs a reviewer |
| e27 | ten files of `access/gin` (E065, E066, E067; `git diff --name-status <base> <tree>` lists them) | `0e9ac4df16d303d0dc8b617fd7bcff00140e0e58` | `abcc2f2612c30e4afecffba035db84d75754e03d` | needs a reviewer |

Reports are in `/Users/bddicken/dev/oxigres/.git/oxigres-reports/`:
`<job>.md` from the porter, `<job>-review.md` from the reviewer.
`threads.txt` there is the running log; its last lines are the pause point.

## 2. What to do first, in this order

1. **Step 1 of section 5** of the instructions (the start-of-session
   checks).
2. **Start four reviewers at once**, one each for e24, e25, e26, e27
   (section 4 of the instructions has the brief; reading only). Tell each:
   - e24: its `spgist_private.rs` and `spgxlog.rs` twins duplicate the main
     line's (they came in with the eight other spgist files); ask for merge
     notes against `HEAD`.
   - e25 and e26: both add twins of the gist headers; ask each for merge
     notes against the other's tree and against `HEAD`. e25 zeroes WAL
     padding bytes the C leaves uninitialized (7 in the split record, 1 in
     the delete record): ask for a ruling. e26 never ran a path that needs
     a second backend (concurrent splits, a scan racing a split): those
     need the closest reading.
   - e27: nothing special.
3. **Start porters in the other slots** (at most eight sub-agents in all;
   fewer while a gate runs is allowed). Base tree: `git rev-parse
   'HEAD^{tree}'`. Next segments:
   - `access/nbtree`, E072 to E079: independent of everything pending.
   - The rest of `access/gin`, E068 to E071 (`ginvacuum.c`, `ginfast.c`,
     `gindatapage.c`; `ginget.c`, `gininsert.c`): tell the porter to copy
     the gin twin files from e27's tree unchanged (`git show
     0e9ac4df16d303d0dc8b617fd7bcff00140e0e58:<path>`) and only add to
     them, so the merge is small.
   - Then the queue: `python3 port/tools/queue.py`. Skip what section 3 of
     the instructions says to skip.
4. **Merge batch 36** while those run: e21, then e22, then e20 (section 3
   below). Then `land.py` for the 20 files, `cargo fmt --all`, `ledger.py`,
   the Linux check on the staged tree (in a shell command of its own), the
   gate, commit, push. Never merge into the checkout while a gate runs.
5. In that commit: delete this file, rewrite section 3 of the instructions
   as usual, and add the items of section 5 below to `port/HANDOFF.md` and
   the commit message where they are marked.

## 3. The fixes the reviewers asked for at the merge of batch 36

Full text: `e21-review.md`, `e22-review.md` (its section 5), `e20-review.md`
(its section 5).

- **e21**: take all eight files as they are. Drop its copies of
  `RELATION_IS_LOCAL`, `att_pointer_alignby` and its `amvalidate.h` line in
  `wrapper.h`: the main line has all three. Optional: the comment at
  `brin_bloom.rs:339`.
- **e22** (after e21): `brin_minmax_multi.rs` as it is. In `brin.rs` line
  1736 change the conversion to
  `Int32GetDatum(double_to_int_as_c(numSummarized))` with
  `use pg_sys::cconv::double_to_int_as_c;` and a comment (more than 2^31
  ranges is reachable; the C gives `INT_MIN` on x86-64). e21's brin twin
  files win; add e22's `BrinGetAutoSummarize` to them. Keep one copy each of
  `table_index_build_scan`, `pgstat_count_index_scan`, `BufferIsInvalid`;
  keep `table_index_build_range_scan`. Add the check-cfg names `BRIN_DEBUG`
  and `DISABLE_LEADER_PARTICIPATION` to `Cargo.toml` by hand (`take1.sh`
  resolves a conflicted `Cargo.toml` to ours).
- **e20**: take all ten files as they are. Drop its `XLogRecHasBlockRef`,
  its `table_index_build_scan` and its `amvalidate.h` line. In
  `hashovfl.rs` at lines 220, 236, 271 and 622 the shifts by
  `hashm_bmshift` panic in the cassert build for a corrupted metapage where
  the compiled C masks the shift count: change them to `wrapping_shr` /
  `wrapping_shl` with a comment.
- **Record in `HANDOFF.md` and the commit message**: a corrupted brin
  metapage or bloom filter gives a zero divisor (`brin_revmap.rs` 54, 65,
  256; `brin_bloom.rs` `% nbits`; `brin.rs` 435, 1239, 1994, 2237, and the
  Asserts at 2082 and 3106). In C that is undefined (a trap on x86-64, 0 on
  arm64); here it is a panic. Line numbers are those of the port trees.

## 4. Helper scripts of the stopped session

They are not in git. They were copied to
`/Users/bddicken/dev/oxigres/.git/oxigres-reports/session-tools/` (call it
`$T`); `$S` below is the new session's own scratchpad.

| Script | What it does |
|---|---|
| `$T/merge/take1.sh <base tree> <port tree>` | `take.py` once, then the standard resolutions (`Cargo.lock`, `Cargo.toml`, `crate.rs` to ours; missing crates added); prints the files still conflicted |
| `$T/merge/shc.sh` | shows the conflict hunks that are left |
| `$T/merge/keepboth.py F`, `keeptheirs.py F`, `port/tools/keepours.py F` | resolve every hunk of one file one way. `keepboth.py` can lose the `}` before a hunk in a Rust file: check |
| `$T/merge/unionmods.py crate.rs` | sorted union of `pub mod` lines |
| `$T/merge/addfn.py F <port tree>` | our side of a twin file plus the items only the port tree has, by name |
| `$T/merge/fin.sh` | `postmerge.py`, `dedupfn.py`, marker check, `git add -A` |
| `$T/gate-loaded.sh` | `port/tools/gate.sh` with 8 test processes and a 600 s step timeout for the behavior suite: the form to use while sub-agents load the machine |
| `$T/pgsys-chunk.sh` | `port/tests/pg_sys-checks.sh` with a kept build directory (`build/pgsys-work`) and a range: `FIRST=11 LAST=22 sh $T/pgsys-chunk.sh` |
| `$T/brief-e20.txt` | a porter brief of the current short form |
| `$T/upd35.py`, `$T/msg35.txt` | the last commit's edits to the instructions and its message, as models |
| `$T/mkcrates_e.py` | made the 28 empty phase E crates |
| `$T/spgist-inet-bug.py` | reproducer for the upstream SP-GiST `inet` finding (section 5) |

The sequence that worked for one tree:

```sh
sh $T/merge/take1.sh <base tree> <port tree>
sh $T/merge/shc.sh                      # look, resolve by hand or with the helpers
sh $T/merge/fin.sh
```

and for the batch, after the last tree:

```sh
python3 port/tools/land.py <the .c files>
cargo fmt --all && python3 port/tools/ledger.py && git add -A
# Linux check on the staged tree, in a Bash command of its own:
T2=$(git write-tree); git -C .claude/worktrees/linux-check checkout -q -- .
git -C .claude/worktrees/linux-check read-tree -u --reset $T2
(nohup sh -c "port/docker/test.sh .claude/worktrees/linux-check --num-processes 3 > $S/linux-b36-pre.log 2>&1; echo linux exit \$? >> $S/linux-b36-pre.log" > /dev/null 2>&1 &)
# the gate, as a background command with the longest timeout (2 hours):
sh $T/gate-loaded.sh > $S/gate-batch36.log 2>&1; echo "gate exit $?" >> $S/gate-batch36.log
```

Expected from the gate: 378 upstream suites OK, 0 failed, 18 skipped;
replay identical over 586 recordings; behavior suite 156 tests identical.
Expected from the Linux check: 372 OK, 20 skipped, the six known failures,
`linux exit 6`. Then commit unsigned and push:

```sh
git commit -q --no-gpg-sign -F $S/msg36.txt
git fetch -q origin && git push -q origin phase-a phase-a:main && git fetch -q . phase-a:main
```

Facts about the harness learned the hard way: a foreground shell command is
moved to the background after 10 minutes and stopped 30 minutes later; a
command started in the background may ask for up to 2 hours; a process
started inside a command dies with it unless it is detached as above;
macOS has no `timeout` command.

## 5. To carry into the next commit and the final report

- **Binding self-checks: done.** All 38 checks of
  `port/tests/pg_sys-checks.sh` passed, in three pieces on three trees
  (1 to 10 on the tree of `a820dd9234`, 11 to 22 on `8c42537608`, 23 to 38
  on `6eaac7f5d2`); the checking macros did not change between them. Say
  so in the next commit message. Run the checks again when a commit
  changes `elog.rs`, `printf.rs`, `pg_check_decl!` or `pg_func!`, and
  never while merging.
- **`elog.c`** (owner's decision, section 8): the reason it stayed C, that
  stable Rust cannot define C-variadic functions, no longer holds; RULES
  section 3 has the form. The owner has been told and has not decided.
- **Two findings in 19.0's own C**, reported to the owner, same behaviour
  in the port:
  - `toast_datum_size()` has an Assert that fires for any indirect input.
  - SP-GiST `inet_ops` index scans return fewer rows than a sequential
    scan for IPv6 quals. Reproducer: `$T/spgist-inet-bug.py`.
- **WAL padding**: the brin update record, the spgist records and (e25,
  not yet ruled on) the gist split and delete records have padding bytes
  that the C logs uninitialized and the port logs as zero.
- **Never compiled anywhere**: x86-64-only code (the radix tree's SSE2
  path, the x86 branch of `double_to_uint32_as_c`, and the earlier cases in
  section 3 of the instructions).
- `radixtree_template!` in `src/pg_sys/include/lib/radixtree.rs` covers
  tidstore's configuration only.
- Small follow-ups: name the tables in the three behavior tests that run a
  database-wide `ANALYZE`; `RUSTFLAGS="--cfg USE_VALGRIND" cargo check -p
  be_postmaster`; the two forms of the stuck-spinlock message wait for the
  owner.
