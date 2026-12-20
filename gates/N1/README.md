# Controller package cost

Run the untimed tests with Python 3.11 or newer from the repository root.

```sh
python3 -B -m unittest discover -s gates/N1 -v
```

CI never starts this measurement. The real run needs the joined controller,
an independent guest supervisor, approved negative controls and an independent
oracle. Only the gate runner uses the measurement commands, inside the bounded
offline guest. Keep the source inputs read-only and the oracle inaccessible to
the measured process. The supervisor must enforce isolation and the deadline
even during validation, on blocked I/O and after errors.

## Comparison

The earlier instrumented Linux arm64 slice put types, wire, check and platform
inside the daemon in A and linked them as four libraries in E. Both kept AIR,
verification and research in the daemon and used the separate numeric checker.
The third edit/gate E/A ratio was 1.360 against 1.10. The negotiation and build
admission follow-up supplied no new timing. The earlier failure stands.

Compare the original packaging first. Any coarser pairing of inseparable pure
modules needs its own review, input seal and output directory referencing the
original seal. Preserve process boundaries and report both results. Claims
cover only the built slice.

## Freeze before timing

```sh
python3 gates/N1/n1.py freeze INPUT
python3 gates/N1/n1.py run INPUT --seal REVIEWED_SHA256 --supervisor METER --out NEW_OUTPUT
```

Freeze hashes relative names, modes and contents. Review the inventory and
approve the printed digest independently before run. Supply the following
files in INPUT, without symlinks.

- `plan.json` holds a nonempty `owners` review list, `scope` (original or
  coarser), `original_seal` for a second comparison, `compiler` (exact
  `rustc -vV` output), `supervisor_sha256`, `binary`, shared Cargo `features`,
  `bodies` as pairs of arm-relative pure source files and `controls` by arm.
  All SHA-256 digests are strings of 64 lowercase hexadecimal characters.
  Check that the body pairs cover all pure algorithms, the same process
  topology and native dependencies, with no alternate implementation.
- `A/` and `E/` are clean locked workspaces. The external lock entries must
  match. For each arm put `leaf.diff`, `public.diff`, `owners.json` (module
  review map), `cache.json` (expected guest baseline), `native.json` (expected
  native inventory), `closures.json` (first-party target names rebuilt by
  leaf, public and noop) and `graph.json` in `inputs/ARM/`. The graph's
  `sha256` covers the exact Cargo tree produced in `arm_run` with the arm
  root replaced by `<root>`. Review the allowlist, build scripts and macros,
  host/target split and link map against independent inventories.
- For each arm, `controls.ARM.negative` and `controls.ARM.positive` map every
  name in `CONTROLS` and `POSITIVE` to a distinct reviewed trace with
  `file` relative to INPUT, `sha256` and `outcome` (refused or observed).
  The checker supplies these from disposable controls, including the same
  valid command with and without negotiation, admission before spawn,
  a worker killed during staging and an independent client disconnect.
  The harness checks trace binding. The checker evaluates actual behavior.
- For each seed and traversal 0 through 12 supply canonical
  `requests/SEED-INDEX.bin` and independent `answers/SEED-INDEX.jsonl`.
  Each answer line is a JSON array
  `[seed,traversal,kind,ordinal,outcome,canonical_hex]`. Compare actual
  line bytes, including the ordered identities and typed results. An
  aggregate digest cannot substitute for the 12,050 records.

## Two integration points

The controller writes `ready` and a newline. For each traversal the harness
sends a JSON line with `arm`, `run_id`, `seed`, `phase` (traverse), `profile`
(release), `traversal` and a fresh `traversal_id`. A little-endian eight-byte
request length and exactly that many bytes follow. Bind operations to seed,
traversal and ordinal. The controller header and supervisor peak must both
echo every field with its original type. Keep this context separate from
canonical answers. The JSON header line also contains elapsed nanoseconds
for edit, view and p,
per-workload copies and ipc bytes, and the invocation counts checked in
`check_calls`. Then it emits the records in `workload` order. Time the actual
operations before emitting results. Stop on input EOF.

Each edit starts with a fresh width-four identity and one replaceable slot.
Alternate pure negations of width four and five. Refused edits need both port
labels and no root. Use the first child for the gate and valid then invalidated
pin. View the first 1,024 immutable outcomes in 16 ordered batches of 64.
Use distinct prebound receipts on one-word f32 groups against +0 with
AbsoluteL2 threshold zero. Residues 0 and 2 match +0, residue 1 independently
replays +1 and misses, and residue 3 has the wrong observation binding and
must be rejected before numerical use.

The approved supervisor accepts one operation argument and a JSON request on
stdin. Its JSON response echoes `operation` and gives `resolved` true only
with adequate measurement resolution. Use a nonsecret observation number
for `run_id`. The required response fields are listed below.

| Operation | Observations |
| --- | --- |
| open | guest_enforced, deadline_enforced |
| begin | run_id, cache |
| reserve | demand in bytes for compiler, linker, guest controls and staging, available bytes, slots, admitted |
| peak | tree, simultaneous attributed peak bytes for this traversal |
| finish | native, host_units, target_units, link_map, release_peak, disk high-water delta, counts for leaked_workers, unauthorized, bad_dispatches, lost_receipts, disagreements |
| close | drained, within_ceiling |

Run five clean pairs in seed order 211, 223, 227, 229, 233, starting with A
on odd blocks. Restore source and output baselines before each edit. Keep
device, compiler and cache policy fixed. Retain the raw logs, package timings,
clean dev wall, dirty units, launch and size. Discard three warmups from the
ratios. Take the median of ten timings per workload and maximum tree peak,
then pair E/A within each seed. The third ordered ratio must be at most 1.10
for each workload and tree, 1.25 for release and leaf, 1.50 for public and
disk. No-op must rebuild zero first-party units. Missing evidence or a
nonpositive denominator withholds the claim. A failed authority check blocks
the target regardless of cost.

### Observation binding

Each control trace is a distinct JSON object with arm, name, outcome and a
nonempty observation. A trace digest may occur only once across both arms.
The owner map assigns module names to entries in the plan's owner list.
The cache inventory needs a nonempty state string and the native inventory
needs an imports array of library names. External locks require checksummed
registry sources.

Each supervisor response echoes all request fields including observation_id.
The harness supplies a distinct run_id per arm and seed. Reservations also
echo phase, profile and command. Peak observations echo the release profile,
traverse phase and traversal index. A missing or stale echo invalidates the run.
