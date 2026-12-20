"""Paired controller build and workload harness. Run only in the approved guest."""

import argparse
from fractions import Fraction
import hashlib
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time
import tomllib
import re
import uuid

SEEDS = (211, 223, 227, 229, 233)
LIMITS = dict(
    edit=Fraction(11, 10),
    view=Fraction(11, 10),
    p=Fraction(11, 10),
    tree=Fraction(11, 10),
    release=Fraction(5, 4),
    leaf=Fraction(5, 4),
    public=Fraction(3, 2),
    disk=Fraction(3, 2),
)
CONTROLS = {
    "direct",
    "renamed-transitive",
    "conditional",
    "feature-unification",
    "build-script",
    "dev-leak",
    "unsafe-core",
    "private-grant",
    "foreign-import",
    "internal-call",
    "emission-in-evaluator",
    "approval-in-client",
    "platform-planner",
    "generated-planner",
    "worker-pool",
    "device-import",
    "sdk-commit",
    "unnegotiated-no-write",
    "memory-before-spawn",
    "threads-before-spawn",
    "omit-edit",
    "stale-view",
    "skip-p",
}
POSITIVE = {
    "legal-vectors",
    "dev-tool-only",
    "worker-shim-only",
    "negotiated-once",
    "worker-kill-controller-live",
    "client-closed",
    "revision-intact",
    "no-partial-stage",
    "reconnect-same-events",
    "workers-drained",
    "receipts-intact",
}


def require(condition, reason):
    if not reason:
        raise ValueError("missing reason")
    if not condition:
        raise ValueError(reason)


def integer(n, minimum=1):
    require(type(n) is int and n >= minimum, f"unresolved measurement or count {n!r}")
    return n


def schedule():
    for i, seed in enumerate(SEEDS):
        for arm in "EA" if i % 2 else "AE":
            yield seed, arm


def workload():
    for i in range(10_000):
        yield "edit", "both-labels-no-root" if i % 2 else "child", i
    yield "gate", "valid-dispatch", 0
    yield "pin", "invalidated-zero-dispatch", 0
    for i in range(1024):
        yield "view", f"batch-{i // 64}", i
    for i in range(1024):
        yield "p", ("meet", "miss", "meet", "unbound")[i % 4], i


def compare(expected, observed):
    require(len(expected) == len(observed), "record count changed")
    for index, (want, got) in enumerate(zip(expected, observed)):
        require(want == got, f"ordered record {index} differs")


def invalidations(change, expected, actual):
    if change == "noop":
        require(not actual, "no-op rebuilt a first-party unit")
    else:
        require(change in ("leaf", "public") and actual, "edit did not rebuild a first-party unit")
    require(sorted(expected) == sorted(actual), f"wrong invalidation closure for {change}")


def admit(demand, available, jobs, slots):
    require(len(demand) == 4, "need compiler, linker, guest and staging reservations")
    require(sum(integer(n, 0) for n in demand) <= integer(available), "memory over budget")
    require(integer(jobs) == 2 <= integer(slots), "need exactly two available build slots")
    return True


def warm(observations):
    require(len(observations) == 13, "need three warmups and ten traversals")
    result = {}
    for key in ("edit", "view", "p", "tree"):
        values = [Fraction(integer(row[key])) for row in observations[3:]]
        result[key] = max(values) if key == "tree" else statistics.median(values)
    return result


def costs(data):
    require(set(data) == set(schedule()), "need exactly five pairs")
    report = {}
    for key, limit in LIMITS.items():
        ratios = []
        for seed in SEEDS:
            a, e = (data[seed, arm][key] for arm in "AE")
            for n in (a, e):
                require(type(n) in (int, Fraction) and n > 0, f"unresolved {key} for {seed}")
            ratios.append(Fraction(e, a))
        third = sorted(ratios)[2]
        report[key] = dict(
            pairs=[str(ratio) for ratio in ratios],
            third=str(third),
            limit=str(limit),
            low=str(min(ratios)),
            high=str(max(ratios)),
            within_limit=third <= limit,
        )
    return report


def valid_digest(value):
    return isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value)


def digest_file(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        while chunk := stream.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def digest_tree(root):
    h = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        require(not path.is_symlink(), f"symlink in frozen input {path}")
        if path.is_dir():
            continue
        require(path.is_file(), f"unexpected input {path}")
        entry = [path.relative_to(root).as_posix(), path.stat().st_mode, digest_file(path)]
        h.update(json.dumps(entry).encode() + b"\n")
    return h.hexdigest()


def member(root, relative):
    require(isinstance(relative, str) and relative.strip(), "invalid frozen file name")
    require(not Path(relative).is_absolute(), "frozen file names must be relative")
    path = (root / relative).resolve()
    require(
        path.is_relative_to(root.resolve()) and path.is_file() and path.stat().st_size,
        f"missing or unconfined input {relative}",
    )
    return path


def read(path):
    return json.loads(path.read_bytes())


def external_packages(root, arm):
    with member(root / arm, "Cargo.lock").open("rb") as f:
        packages = tomllib.load(f)["package"]
    for package in packages:
        if "source" in package:
            require(
                package["source"].startswith("registry+") and valid_digest(package.get("checksum")),
                "only registry sources with checksums are supported",
            )
    return sorted(
        (p["name"], p["version"], p["source"], p["checksum"]) for p in packages if "source" in p
    )


def check_locks(root):
    require(external_packages(root, "A") == external_packages(root, "E"), "external locks differ")


def evidence(directory, spec, arm, seen):
    traces = []
    for role, names, outcome in [
        ("negative", CONTROLS, "refused"),
        ("positive", POSITIVE, "observed"),
    ]:
        for name in names:
            entries = spec.get(role)
            require(
                isinstance(entries, dict) and isinstance(entries.get(name), dict),
                f"missing controls for {name}",
            )
            item = entries[name]
            require(valid_digest(item.get("sha256")), f"invalid trace digest for {name}")
            trace = member(directory, item.get("file"))
            require(item["sha256"] not in seen, f"reused control trace for {name}")
            seen.add(item["sha256"])
            require(
                item["sha256"] == digest_file(trace) and item.get("outcome") == outcome,
                f"missing independent evidence for {name}",
            )

            traces.append((trace, name, outcome))
    for trace, name, outcome in traces:
        data = read(trace)
        require(
            data.get("arm") == arm
            and data.get("name") == name
            and data.get("outcome") == outcome
            and data.get("observation"),
            f"wrong arm or control observation for {name}",
        )


def inventory(base, owners):
    for name in ("graph", "cache", "native", "owners"):
        data = read(base / (name + ".json"))
        require(isinstance(data, dict) and data, f"invalid {name} inventory")
        if name == "graph":
            require(valid_digest(data.get("sha256")), "invalid graph digest")
        elif name == "owners":
            require(
                all(k.strip() and v in owners for k, v in data.items()), "unreviewed module owner"
            )
        elif name == "native":
            imports = data.get("imports")
            require(
                isinstance(imports, list)
                and all(isinstance(i, str) and i.strip() for i in imports),
                "invalid native imports",
            )
        else:
            require(
                isinstance(data.get("state"), str) and data["state"].strip(), "missing cache state"
            )


def oracle(path, seed, traversal):
    lines = path.read_bytes().splitlines()
    require(len(lines) == 12050, "incomplete independent answer stream")
    for row, (kind, outcome, index) in zip(lines, workload()):
        record = json.loads(row)
        require(
            record[:5] == [seed, traversal, kind, index, outcome]
            and len(record) == 6
            and bytes.fromhex(record[5]),
            f"invalid oracle at {kind} {index}",
        )
    return lines


def freeze(root):
    seal = digest_tree(root)
    spec = read(member(root, "plan.json"))
    require(isinstance(spec, dict), "invalid plan")
    owners = spec.get("owners")
    require(
        isinstance(owners, list)
        and owners
        and all(isinstance(o, str) and o.strip() for o in owners),
        "freeze the owners list",
    )
    require(spec.get("scope") in ("original", "coarser"), "unknown scope")
    if spec["scope"] == "coarser" or "original_seal" in spec:
        require(
            valid_digest(spec.get("original_seal")) and spec["original_seal"] != seal,
            "a second comparison needs a distinct original_seal",
        )
    bodies = spec.get("bodies")
    require(
        isinstance(bodies, list)
        and bodies
        and all(isinstance(pair, list) and len(pair) == 2 for pair in bodies),
        "expected pairs of pure bodies",
    )
    for a, e in spec["bodies"]:
        require(
            member(root / "A", a).read_bytes() == member(root / "E", e).read_bytes(),
            f"different pure source bodies {a}, {e}",
        )
    binary = spec.get("binary")
    require(
        isinstance(binary, str)
        and re.fullmatch(r"[^/\\\s\x00]+", binary)
        and binary not in (".", ".."),
        "invalid binary name",
    )
    require(
        isinstance(spec.get("compiler"), str) and spec["compiler"].strip(),
        "missing compiler identity",
    )
    features = spec.get("features")
    require(
        isinstance(features, list)
        and all(isinstance(f, str) and re.fullmatch(r"[^,\s\x00]+", f) for f in features),
        "invalid features",
    )
    require(valid_digest(spec.get("supervisor_sha256")), "invalid supervisor_sha256")
    controls = spec.get("controls")
    require(
        isinstance(controls, dict) and all(isinstance(controls.get(arm), dict) for arm in "AE"),
        "missing arm controls",
    )
    check_locks(root)
    seen = set()
    for arm in "AE":
        source = root / arm
        require(not (source / "target").exists(), "arm has a populated target")
        for name in ("Cargo.lock", "Cargo.toml"):
            member(source, name)
        for name in (
            "leaf.diff",
            "public.diff",
            "graph.json",
            "closures.json",
            "cache.json",
            "native.json",
            "owners.json",
        ):
            member(root, f"inputs/{arm}/{name}")
        for phase in ("leaf", "public", "noop"):
            closure = read(root / f"inputs/{arm}/closures.json")[phase]
            require(
                isinstance(closure, list) and all(isinstance(x, str) and x for x in closure),
                f"invalid closure for {arm} {phase}",
            )
            invalidations(phase, closure, closure)
        inventory(root / "inputs" / arm, spec["owners"])
        evidence(root, spec["controls"][arm], arm, seen)
    for seed in SEEDS:
        for traversal in range(13):
            member(root, f"requests/{seed}-{traversal}.bin")
            oracle(member(root, f"answers/{seed}-{traversal}.jsonl"), seed, traversal)
    require(seal == digest_tree(root), "inputs changed during freeze")
    return seal, spec


def save(path, data):
    with path.open("x") as out:
        json.dump(data, out, indent=2, allow_nan=False)
        out.write("\n")


def echoes(record, request):
    return isinstance(record, dict) and all(
        k in record and type(record[k]) is type(v) and record[k] == v for k, v in request.items()
    )


# JOIN: independent guest supervisor supplies admission, simultaneous tree peak,
# disk high-water, native inspection and containment. Missing observations fail.
def meter(program, operation, **request):
    request["observation_id"] = uuid.uuid4().hex
    result = subprocess.run(
        [program, operation], input=json.dumps(request).encode(), stdout=subprocess.PIPE, check=True
    )
    record = json.loads(result.stdout)
    require(
        record.get("operation") == operation
        and record.get("resolved") is True
        and echoes(record, request),
        f"unresolved {operation} evidence",
    )
    return record


def environment(target):
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(
            (
                "CARGO_PROFILE_",
                "CARGO_TARGET_",
                "RUSTFLAGS",
                "CARGO_ENCODED_RUSTFLAGS",
                "RUSTC_WRAPPER",
                "RUSTC_WORKSPACE_WRAPPER",
                "CARGO_INCREMENTAL",
            )
        )
    }
    env.update(
        CARGO_TARGET_DIR=str(target),
        CARGO_NET_OFFLINE="true",
        CARGO_BUILD_JOBS="2",
        CARGO_PROFILE_DEV_OPT_LEVEL="0",
        CARGO_PROFILE_DEV_INCREMENTAL="true",
        CARGO_PROFILE_RELEASE_OPT_LEVEL="3",
        CARGO_PROFILE_RELEASE_INCREMENTAL="false",
        CARGO_PROFILE_RELEASE_LTO="false",
        CARGO_PROFILE_RELEASE_CODEGEN_UNITS="16",
        RUSTFLAGS="",
    )
    return env


def build(src, target, phase, plan, out, supervisor, context):
    release = phase == "release"
    env = environment(target)
    command = [
        "cargo",
        "build",
        "--locked",
        "--offline",
        "--jobs",
        "2",
        "--timings",
        "--message-format=json-render-diagnostics",
        "--bin",
        plan["binary"],
        "--no-default-features",
    ]
    if plan["features"]:
        command.extend(["--features", ",".join(plan["features"])])
    if release:
        command.append("--release")
    decision = meter(
        supervisor,
        "reserve",
        **context,
        phase=phase,
        profile="release" if release else "dev",
        command=command,
    )
    save(out / f"{phase}-reservation.json", decision)
    admit(decision["demand"], decision["available"], 2, decision["slots"])
    require(decision["admitted"] is True, "supervisor denied build before spawn")
    log = out / f"{phase}.jsonl"
    with log.open("xb") as stream:
        start = time.monotonic_ns()
        subprocess.run(command, cwd=src, env=env, stdout=stream, check=True)
        wall = integer(time.monotonic_ns() - start)
    timings = target / "cargo-timings" / "cargo-timing.html"
    shutil.copyfile(timings, out / f"{phase}.html")
    units = [json.loads(line) for line in log.read_bytes().splitlines()]
    dirty = sorted(
        {
            u["target"]["name"]
            for u in units
            if u["reason"] == "compiler-artifact"
            and u["package_id"].startswith("path+")
            and not u["fresh"]
        }
    )
    if phase in ("leaf", "public", "noop"):
        invalidations(phase, plan["closures"][phase], dirty)
    return dict(ns=wall, dirty=dirty)


def check_calls(calls):
    expected = dict(
        edit=10000, view=1024, batches=16, p=1024, gate=1, pin=2, dispatch=1, invalid_dispatch=0
    )
    require(
        calls == expected and all(type(count) is int for count in calls.values()),
        "wrong path counts",
    )


def traverse(binary, root, seed, out, supervisor, context):
    # JOIN: the measured controller executes the requests and reports internal
    # intervals. Only requests travel to it. Expected records stay in the harness.
    observations = []
    start = time.monotonic_ns()
    with subprocess.Popen(
        [binary], cwd=binary.parent, stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as child:
        try:
            require(child.stdout.readline() == b"ready\n", "missing controller readiness")
            launch = integer(time.monotonic_ns() - start)
            for i in range(13):
                envelope = dict(
                    context,
                    phase="traverse",
                    profile="release",
                    traversal=i,
                    traversal_id=uuid.uuid4().hex,
                )
                payload = (root / f"requests/{seed}-{i}.bin").read_bytes()
                child.stdin.write(json.dumps(envelope).encode() + b"\n")
                child.stdin.write(len(payload).to_bytes(8, "little") + payload)
                child.stdin.flush()
                header = json.loads(child.stdout.readline())
                require(echoes(header, envelope), "stale traversal")
                rows = [child.stdout.readline().removesuffix(b"\n") for _ in range(12050)]
                (out / f"{i}.jsonl").write_bytes(b"\n".join(rows) + b"\n")
                compare(oracle(root / f"answers/{seed}-{i}.jsonl", seed, i), rows)
                check_calls(header["calls"])
                for key in ("edit", "view", "p"):
                    integer(header[key])
                    integer(header["copies"][key], 0)
                    integer(header["ipc"][key], 0)
                peak = meter(supervisor, "peak", **envelope)
                header["tree"] = integer(peak["tree"])
                observations.append(header)
                save(out / f"{i}.json", header)
            child.stdin.close()
            require(
                not child.stdout.read(1) and child.wait() == 0, "extra output or failed controller"
            )
        finally:
            if child.poll() is None:
                child.kill()
    return launch, observations


def arm_run(root, seed, arm, plan, out, supervisor):
    inputs = root / "inputs" / arm
    spec = dict(plan, closures=read(inputs / "closures.json"))
    out.mkdir()
    with tempfile.TemporaryDirectory(dir=out) as work:
        work = Path(work)
        src, target = work / "src", work / "target"
        context = dict(seed=seed, arm=arm, run_id=uuid.uuid4().hex)
        started = meter(supervisor, "begin", **context, work=str(work))
        save(out / "begin.json", started)
        try:
            require(started["cache"] == read(inputs / "cache.json"), "cache baseline changed")
            shutil.copytree(root / arm, src)
            env = environment(target)
            tree = [
                "cargo",
                "tree",
                "--offline",
                "--locked",
                "--no-default-features",
                "--edges",
                "normal,build,features",
                "--prefix",
                "depth",
                "--format",
                "{p} {f}",
            ]
            if plan["features"]:
                tree.extend(["--features", ",".join(plan["features"])])
            raw_graph = subprocess.check_output(tree, cwd=src, env=env)
            graph = raw_graph.replace(os.fsencode(src), b"<root>")
            (out / "tree.txt").write_bytes(graph)
            require(
                digest_file(out / "tree.txt") == read(inputs / "graph.json")["sha256"],
                "graph differs",
            )
            builds = {"dev": build(src, target, "dev", spec, out, supervisor, context)}
            shutil.copytree(target, work / "baseline")
            for phase in ("leaf", "public", "noop"):
                shutil.rmtree(src)
                shutil.rmtree(target)
                shutil.copytree(root / arm, src)
                shutil.copytree(work / "baseline", target)
                if phase != "noop":
                    subprocess.run(
                        ["git", "apply", "--whitespace=error", inputs / f"{phase}.diff"],
                        cwd=src,
                        check=True,
                    )
                builds[phase] = build(src, target, phase, spec, out, supervisor, context)
            shutil.rmtree(target)
            shutil.rmtree(work / "baseline")
            builds["release"] = build(src, target, "release", spec, out, supervisor, context)
            save(out / "builds.json", builds)
            binary = member(target / "release", plan["binary"])
            launch, observations = traverse(binary, root, seed, out, supervisor, context)
            save(out / "launch.json", dict(ns=launch, bytes=binary.stat().st_size))
        finally:
            final = meter(supervisor, "finish", **context)
            save(out / "finish.json", final)
        require(final["native"] == read(inputs / "native.json"), "native inventory changed")
        integer(final["release_peak"])
        for key in ("host_units", "target_units", "link_map"):
            require(final[key], f"missing {key} evidence")
        require(
            all(
                integer(final[k], 0) == 0
                for k in (
                    "leaked_workers",
                    "unauthorized",
                    "bad_dispatches",
                    "lost_receipts",
                    "disagreements",
                )
            ),
            "authority or correctness failure",
        )
        measures = warm(observations)
        measures.update({k: builds[k]["ns"] for k in ("release", "leaf", "public")})
        measures["disk"] = integer(final["disk"])
        return measures


def run(root, seal, spec, supervisor, out):
    require(digest_file(supervisor) == spec["supervisor_sha256"], "unreviewed supervisor")
    require(not out.is_relative_to(root), "use a fresh output root outside the freeze")
    require(
        subprocess.check_output(["rustc", "-vV"], text=True) == spec["compiler"], "compiler changed"
    )
    out.mkdir()
    save(out / "freeze.json", dict(sha256=seal, plan=spec))
    session = meter(supervisor, "open", seal=seal, output=str(out))
    save(out / "session.json", session)
    require(
        session["guest_enforced"] is True and session["deadline_enforced"] is True,
        "missing guest containment or independent deadline",
    )
    results = {}
    try:
        for seed, arm in schedule():
            results[seed, arm] = arm_run(root, seed, arm, spec, out / f"{seed}-{arm}", supervisor)
        for seed in SEEDS:
            for i in range(13):
                require(
                    digest_file(out / f"{seed}-A/{i}.jsonl")
                    == digest_file(out / f"{seed}-E/{i}.jsonl"),
                    "arm outputs differ",
                )
        require(digest_tree(root) == seal, "frozen files changed during the run")
    finally:
        closed = meter(supervisor, "close", seal=seal)
        save(out / "closed.json", closed)
    require(
        closed["drained"] is True and closed["within_ceiling"] is True,
        "missing drain or validation exceeded the ceiling",
    )
    report = costs(results)
    save(out / "ratios.json", report)
    return all(row["within_limit"] for row in report.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("freeze", "run"))
    parser.add_argument("root")
    parser.add_argument("--seal")
    parser.add_argument("--supervisor")
    parser.add_argument("--out")
    args = parser.parse_args()
    root = Path(args.root).resolve()
    seal, spec = freeze(root)
    if args.operation == "freeze":
        print(seal)
        return 0
    require(
        args.seal == seal and args.supervisor and args.out,
        "run needs the reviewed seal, supervisor and fresh output",
    )
    return (
        0 if run(root, seal, spec, Path(args.supervisor).resolve(), Path(args.out).resolve()) else 1
    )


if __name__ == "__main__":
    raise SystemExit(main())
