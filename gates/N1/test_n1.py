"""Untimed contract checks. Never build or launch a measured arm here."""

import ast
import builtins
import inspect
import hashlib
import sys
import copy
import io, json
from unittest import mock
from fractions import Fraction
import pathlib
import tempfile
import unittest

import n1


# External receivers are reviewed in the function that uses them. Compare
# full expressions, so a similarly named method on a validator cannot pass.
REVIEWED_METHODS = {
    "warm": ["statistics.median"],
    "costs": ["LIMITS.items", "ratios.append"],
    "valid_digest": ["re.fullmatch"],
    "digest_file": ["h.hexdigest", "h.update", "hashlib.sha256", "path.open", "stream.read"],
    "digest_tree": [
        "h.hexdigest",
        "h.update",
        "hashlib.sha256",
        "json.dumps",
        "json.dumps(entry).encode",
        "path.is_dir",
        "path.is_file",
        "path.is_symlink",
        "path.relative_to",
        "path.relative_to(root).as_posix",
        "path.stat",
        "root.rglob",
    ],
    "member": [
        "(root / relative).resolve",
        "Path(relative).is_absolute",
        "path.is_file",
        "path.is_relative_to",
        "path.stat",
        "relative.strip",
        "root.resolve",
    ],
    "read": ["json.loads", "path.read_bytes"],
    "external_packages": [
        "member(root / arm, 'Cargo.lock').open",
        "package.get",
        "package['source'].startswith",
        "tomllib.load",
    ],
    "evidence": ["data.get", "entries.get", "item.get", "seen.add", "spec.get", "traces.append"],
    "inventory": ["data.get", "data.items", "data['state'].strip", "i.strip", "k.strip"],
    "oracle": ["bytes.fromhex", "json.loads", "path.read_bytes", "path.read_bytes().splitlines"],
    "freeze": [
        "(source / 'target').exists",
        "controls.get",
        "member(root / 'A', a).read_bytes",
        "member(root / 'E', e).read_bytes",
        "o.strip",
        "re.fullmatch",
        "spec.get",
        "spec['compiler'].strip",
    ],
    "save": ["json.dump", "out.write", "path.open"],
    "echoes": ["request.items"],
    "meter": [
        "json.dumps",
        "json.dumps(request).encode",
        "json.loads",
        "record.get",
        "subprocess.run",
        "uuid.uuid4",
    ],
    "environment": ["env.update", "k.startswith", "os.environ.items"],
    "build": [
        "','.join",
        "command.append",
        "command.extend",
        "json.loads",
        "log.open",
        "log.read_bytes",
        "log.read_bytes().splitlines",
        "shutil.copyfile",
        "subprocess.run",
        "time.monotonic_ns",
        "u['package_id'].startswith",
    ],
    "check_calls": ["calls.values"],
    "traverse": [
        "(out / f'{i}.jsonl').write_bytes",
        "(root / f'requests/{seed}-{i}.bin').read_bytes",
        "b'\\n'.join",
        "child.kill",
        "child.poll",
        "child.stdin.close",
        "child.stdin.flush",
        "child.stdin.write",
        "child.stdout.read",
        "child.stdout.readline",
        "child.stdout.readline().removesuffix",
        "child.wait",
        "json.dumps",
        "json.dumps(envelope).encode",
        "json.loads",
        "len(payload).to_bytes",
        "observations.append",
        "subprocess.Popen",
        "time.monotonic_ns",
        "uuid.uuid4",
    ],
    "arm_run": [
        "','.join",
        "(out / 'tree.txt').write_bytes",
        "binary.stat",
        "raw_graph.replace",
        "measures.update",
        "os.fsencode",
        "out.mkdir",
        "shutil.copytree",
        "shutil.rmtree",
        "subprocess.check_output",
        "subprocess.run",
        "tempfile.TemporaryDirectory",
        "tree.extend",
        "uuid.uuid4",
    ],
    "run": ["out.is_relative_to", "out.mkdir", "report.values", "subprocess.check_output"],
    "main": [
        "argparse.ArgumentParser",
        "Path(args.out).resolve",
        "Path(args.root).resolve",
        "Path(args.supervisor).resolve",
        "parser.add_argument",
        "parser.parse_args",
    ],
}
REVIEWED_FUNCTIONS = set(
    "Fraction Path ValueError all dict enumerate isinstance len list max min print range set sorted str sum type zip".split()
)


# Values read as fields rather than called. All other attribute references
# must be reviewed direct calls, including arguments to higher-order functions.
REVIEWED_FIELDS = {
    "args.operation",
    "args.out",
    "args.root",
    "args.seal",
    "args.supervisor",
    "binary.parent",
    "binary.stat().st_size",
    "child.stdin",
    "child.stdout",
    "os.environ",
    "path.stat().st_mode",
    "path.stat().st_size",
    "result.stdout",
    "subprocess.PIPE",
    "uuid.uuid4().hex",
}
REVIEWED_MODULES = set(
    "argparse hashlib json os re shutil statistics subprocess tempfile time tomllib uuid".split()
)
REVIEWED_CONSTANTS = {"LIMITS", "SEEDS", "CONTROLS", "POSITIVE", "__doc__"}


def check_references(function, helpers):
    nodes = list(ast.walk(function))
    protected = (
        helpers | REVIEWED_FUNCTIONS | REVIEWED_MODULES | REVIEWED_CONSTANTS | {"int", "bytes"}
    )
    direct = {n.func for n in nodes if isinstance(n, ast.Call)}
    # isinstance and type comparisons inspect types as values, never callbacks.
    type_values = set()
    for node in nodes:
        if (
            isinstance(node, ast.Call)
            and isinstance(node.func, ast.Name)
            and node.func.id == "isinstance"
        ):
            type_values.update(node.args[1:2])
        if (
            isinstance(node, ast.Compare)
            and isinstance(node.left, ast.Call)
            and ast.unparse(node.left.func) == "type"
        ):
            for value in node.comparators:
                type_values.update(value.elts if isinstance(value, ast.Tuple) else [value])
    # Protect local method receivers as well as imported and helper names.
    receivers = set()
    for call in direct:
        if isinstance(call, ast.Attribute):
            owner = call.value
            while isinstance(owner, (ast.Subscript, ast.Attribute)):
                owner = owner.value
            if isinstance(owner, ast.Name):
                receivers.add(owner.id)
    bound = set()
    for node in nodes:
        if node is function:
            continue
        if isinstance(
            node,
            (
                ast.FunctionDef,
                ast.AsyncFunctionDef,
                ast.ClassDef,
                ast.Lambda,
                ast.Import,
                ast.ImportFrom,
                ast.Global,
                ast.Nonlocal,
                ast.Match,
            ),
        ):
            raise AssertionError(f"unreviewed binding in {function.name} at {node.lineno}")
        if isinstance(node, ast.arg):
            target = node.arg
        elif isinstance(node, ast.ExceptHandler):
            target = node.name
        elif isinstance(node, ast.Name) and not isinstance(node.ctx, ast.Load):
            target = node.id
        else:
            continue
        if target in protected or (target in receivers and target in bound):
            raise AssertionError(f"shadowed or rebound name {target} at {node.lineno}")
        bound.add(target)
    for node in nodes:
        if node in direct:
            continue
        if isinstance(node, ast.Attribute):
            if not isinstance(node.ctx, ast.Load) or ast.unparse(node) not in REVIEWED_FIELDS:
                raise AssertionError(
                    f"indirect attribute reference {ast.unparse(node)} at {node.lineno}"
                )
        if not isinstance(node, ast.Name) or not isinstance(node.ctx, ast.Load):
            continue
        if node in type_values and node.id in {"int", "Fraction", "dict", "list", "str"}:
            continue
        if node.id == "bytes" and any(
            isinstance(f, ast.Attribute) and f.value is node for f in direct
        ):
            continue
        if node.id not in bound | REVIEWED_CONSTANTS | REVIEWED_MODULES:
            raise AssertionError(f"indirect or unreviewed reference {node.id} at {node.lineno}")


class Harness(unittest.TestCase):
    def test_refuse_indirect_references(self):
        for body in [
            "sorted(owners, key=Owner.key)",
            "max(owners, key=Owner.key)",
            "sorted(owners, key=str)",
            "return require",
            "saved = report.values",
            "for print in owners: print(owners)",
            "report = owners",
        ]:
            with self.subTest(body=body), self.assertRaisesRegex(
                AssertionError, "indirect|shadowed"
            ):
                definition = ast.parse(
                    f"def run(owners, report):\n    {body}\n    report.values()"
                ).body[0]
                check_references(definition, {"require", "run"})

    def test_schedule(self):
        self.assertEqual(
            list(n1.schedule()),
            [
                (211, "A"),
                (211, "E"),
                (223, "E"),
                (223, "A"),
                (227, "A"),
                (227, "E"),
                (229, "E"),
                (229, "A"),
                (233, "A"),
                (233, "E"),
            ],
        )

    def test_freeze(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            path = root / "owners"
            path.write_text("review group")
            old = n1.digest_tree(root)
            path.write_text("changed")
            self.assertNotEqual(n1.digest_tree(root), old)
            (root / "alias").symlink_to(path)
            with self.assertRaises(ValueError):
                n1.digest_tree(root)

    def test_cost_limits_and_unresolved_measures(self):
        data = {(seed, arm): {key: 100 for key in n1.LIMITS} for seed, arm in n1.schedule()}
        for seed, ratio in zip(n1.SEEDS, [111, 103, 110, 115, 105]):
            data[seed, "E"]["edit"] = ratio
        result = n1.costs(data)
        self.assertEqual(result["edit"]["third"], "11/10")
        self.assertTrue(result["edit"]["within_limit"])
        data[227, "E"]["edit"] += 1
        self.assertFalse(n1.costs(data)["edit"]["within_limit"])
        for key, limit in n1.LIMITS.items():
            pair = copy.deepcopy(data)
            for seed in n1.SEEDS:
                pair[seed, "E"][key] = int(100 * limit)
            self.assertTrue(n1.costs(pair)[key]["within_limit"])
            for seed in n1.SEEDS:
                pair[seed, "E"][key] += 1
            self.assertFalse(n1.costs(pair)[key]["within_limit"])
        for bad in [0, None, -1, True, float("nan")]:
            data[211, "A"]["view"] = bad
            with self.assertRaises(ValueError):
                n1.costs(data)

    def test_observations(self):
        obs = [{"edit": v, "view": 5, "p": 1, "tree": 10 + v} for v in range(1, 14)]
        self.assertEqual(n1.warm(obs), {"edit": Fraction(17, 2), "view": 5, "p": 1, "tree": 23})
        with self.assertRaises(ValueError):
            n1.warm(obs[1:])

    def test_admit_before_spawn(self):
        self.assertTrue(n1.admit([4, 3, 2, 1], 10, 2, 2))
        for args in [
            ([4, 3, 2, 2], 10, 2, 2),
            ([4, 3, 2, 1], 10, 3, 2),
            ([1], 10, 2, 2),
            ([4, -1, 2, 1], 10, 2, 2),
        ]:
            with self.assertRaises(ValueError):
                n1.admit(*args)

    def test_raw_records_beat_summary_identity(self):
        expected = [b"edit", b"view1", b"view2", b"p", b"summary"]
        for wrong in [
            expected[1:],
            expected[:2] + expected[1:2] + expected[3:],
            expected[:3] + expected[4:],
        ]:
            with self.assertRaises(ValueError):
                n1.compare(expected, wrong)
        n1.compare(expected, expected)

    def test_invalidation(self):
        n1.invalidations("noop", [], [])
        with self.assertRaises(ValueError):
            n1.invalidations("noop", ["types"], ["types"])
        with self.assertRaises(ValueError):
            n1.invalidations("leaf", ["platform"], ["daemon"])

    def test_workload(self):
        rows = list(n1.workload())
        self.assertEqual(len(rows), 12050)
        self.assertEqual(sum(r[1] == "child" for r in rows), 5000)
        self.assertEqual(sum(r[1] == "both-labels-no-root" for r in rows), 5000)
        self.assertEqual(sum(r[1] == "unbound" for r in rows), 256)
        self.assertEqual(sum(r[1] == "miss" for r in rows), 256)
        self.assertEqual(sum(r[1] == "meet" for r in rows), 512)
        self.assertEqual(rows[10001], ("pin", "invalidated-zero-dispatch", 0))
        self.assertEqual(rows[11025], ("view", "batch-15", 1023))

    def test_incomplete_freeze(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            (root / "plan.json").write_text('{"owners":[]}')
            with self.assertRaisesRegex(ValueError, "owner"):
                n1.freeze(root)
            (root / "plan.json").write_text(
                '{"owners":["group"],"scope":"original","bodies":[["code","code"]]}'
            )
            for arm in "AE":
                (root / arm).mkdir()
                (root / arm / "code").write_text(arm)
            with self.assertRaisesRegex(ValueError, "different pure"):
                n1.freeze(root)

    def test_bad_closure_and_controls(self):
        with self.assertRaises(ValueError):
            n1.invalidations("public", [], [])
        with self.assertRaises(ValueError):
            n1.check_calls(
                dict(
                    edit=10000,
                    view=1024,
                    batches=16,
                    p=1024,
                    gate=1,
                    pin=2,
                    dispatch=1,
                    invalid_dispatch=1,
                )
            )
        with self.assertRaises(ValueError):
            n1.check_calls(
                dict(
                    edit=10000,
                    view=1024,
                    batches=16,
                    p=1023,
                    gate=1,
                    pin=2,
                    dispatch=1,
                    invalid_dispatch=0,
                )
            )

    def test_profile(self):
        env = n1.environment("output")
        self.assertEqual(env["CARGO_BUILD_JOBS"], "2")
        self.assertEqual(env["CARGO_NET_OFFLINE"], "true")
        self.assertEqual(env["CARGO_PROFILE_RELEASE_CODEGEN_UNITS"], "16")
        self.assertEqual(env["CARGO_PROFILE_RELEASE_LTO"], "false")
        self.assertEqual(env["CARGO_PROFILE_RELEASE_INCREMENTAL"], "false")
        self.assertEqual(env["CARGO_PROFILE_DEV_INCREMENTAL"], "true")
        self.assertEqual(env["RUSTFLAGS"], "")

    def test_ordered_oracle(self):
        import json

        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory) / "oracle"
            path.write_text(
                "".join(json.dumps([211, 0, k, i, s, "ff"]) + "\n" for k, s, i in n1.workload())
            )
            n1.oracle(path, 211, 0)
            with self.assertRaises(ValueError):
                n1.oracle(path, 211, 1)

    def test_distinct_control_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            (root / "trace").write_bytes(b"observation")
            trace = dict(file="trace", sha256=n1.digest_file(root / "trace"))
            spec = {
                "negative": {k: dict(trace, outcome="refused") for k in n1.CONTROLS},
                "positive": {k: dict(trace, outcome="observed") for k in n1.POSITIVE},
            }
            with self.assertRaisesRegex(ValueError, "reused"):
                n1.evidence(root, spec, "A", set())

    def test_external_locks_must_match(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            for arm in "AE":
                (root / arm).mkdir()
                (root / arm / "Cargo.lock").write_text(
                    f'[[package]]\nname="unit"\nversion="1"\nsource="registry+x"\nchecksum="{arm.lower()*64}"'
                )
            with self.assertRaisesRegex(ValueError, "locks differ"):
                n1.check_locks(root)


class Evidence(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = pathlib.Path(temp.name)

    def test_limits(self):
        self.assertEqual(
            n1.LIMITS,
            dict(
                edit=Fraction(11, 10),
                view=Fraction(11, 10),
                p=Fraction(11, 10),
                tree=Fraction(11, 10),
                release=Fraction(5, 4),
                leaf=Fraction(5, 4),
                public=Fraction(3, 2),
                disk=Fraction(3, 2),
            ),
        )

    def plan(self):
        r = self.root
        plan = dict(
            owners=["group"],
            scope="original",
            bodies=[["code", "code"]],
            controls={},
            binary="bin",
            compiler="rustc fixture",
            features=[],
            supervisor_sha256="a" * 64,
        )
        for arm in "AE":
            (r / arm).mkdir()
            for name in ["Cargo.toml", "code"]:
                (r / arm / name).write_text("body")
            (r / arm / "Cargo.lock").write_text("package=[]")
            base = r / "inputs" / arm
            base.mkdir(parents=True)
            for name in ["leaf.diff", "public.diff"]:
                (base / name).write_text("diff")
            for name, data in dict(
                graph={"sha256": "a" * 64},
                native={"imports": ["lib"]},
                cache={"state": "cold"},
                owners={"code": "group"},
                closures={"leaf": ["a"], "public": ["b"], "noop": []},
            ).items():
                n1.save(base / (name + ".json"), data)
            plan["controls"][arm] = {}
            for role, names, outcome in [
                ("negative", n1.CONTROLS, "refused"),
                ("positive", n1.POSITIVE, "observed"),
            ]:
                entries = plan["controls"][arm][role] = {}
                for name in names:
                    path = base / name
                    n1.save(path, dict(arm=arm, name=name, outcome=outcome, observation="trace"))
                    entries[name] = dict(
                        file=str(path.relative_to(r)), sha256=n1.digest_file(path), outcome=outcome
                    )
        n1.save(r / "plan.json", plan)
        return plan

    @mock.patch.object(n1, "SEEDS", ())
    def test_freeze_plan_fields(self):
        plan = self.plan()
        path = self.root / "plan.json"
        n1.freeze(self.root)
        for key in plan:
            path.write_text(json.dumps({k: v for k, v in plan.items() if k != key}))
            with self.subTest(missing=key), self.assertRaisesRegex(ValueError, key):
                n1.freeze(self.root)
        for key, values in dict(
            binary=["", ".", "..", "../bin", "a\\b", 1],
            compiler=[None, "  "],
            features=["f", [1], [" "], ["a,b"]],
            bodies=[["cc"], ["code"]],
            controls=[[]],
        ).items():
            for value in values:
                path.write_text(json.dumps(dict(plan, **{key: value})))
                with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                    n1.freeze(self.root)

    @mock.patch.object(n1, "SEEDS", ())
    def test_freeze_single_invalid_field(self):
        plan = self.plan()
        path = self.root / "plan.json"
        # "cc" unpacks to the same two existing files as ["c", "c"].
        for arm in "AE":
            (self.root / arm / "c").write_text("body")
        for valid in [
            plan,
            dict(plan, scope="coarser", original_seal="b" * 64),
            dict(plan, bodies=[["c", "c"]]),
        ]:
            path.write_text(json.dumps(valid))
            n1.freeze(self.root)
        for field, invalid, reason in [
            ("coarser", dict(scope="coarser"), "original_seal"),
            ("original", dict(original_seal="bad"), "original_seal"),
            ("owner", dict(owners=["group", "  "]), "owners"),
            ("body", dict(bodies=["cc"]), "pairs"),
            ("scope", dict(scope="unknown"), "scope"),
        ]:
            path.write_text(json.dumps(dict(plan, **invalid)))
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, reason):
                n1.freeze(self.root)

    @mock.patch.object(n1, "SEEDS", ())
    def test_control_outcome(self):
        plan = self.plan()
        n1.freeze(self.root)
        for role, wrong in [("positive", "refused"), ("negative", "observed")]:
            trace = next(iter(plan["controls"]["A"][role].values()))
            previous = trace["outcome"]
            trace["outcome"] = wrong
            (self.root / "plan.json").write_text(json.dumps(plan))
            with self.subTest(role=role), self.assertRaisesRegex(
                ValueError, "independent evidence"
            ):
                n1.freeze(self.root)
            trace["outcome"] = previous

    @mock.patch.object(n1, "SEEDS", ())
    def test_matching_invalid_lock_checksums(self):
        self.plan()
        for checksum in ["a" * 64, "z" * 64, "a" * 63, "A" * 64]:
            for arm in "AE":
                (self.root / arm / "Cargo.lock").write_text(
                    f'[[package]]\nname="unit"\nversion="1"\nsource="registry+x"\nchecksum="{checksum}"'
                )
            if checksum == "a" * 64:
                n1.freeze(self.root)
            else:
                with self.subTest(checksum=checksum), self.assertRaisesRegex(
                    ValueError, "checksums"
                ):
                    n1.freeze(self.root)

    @mock.patch.object(n1, "SEEDS", ())
    def test_freeze_digest_types(self):
        plan = self.plan()
        for digest in [int("1" * 64), "AB" * 32, "a" * 63, "x" * 64, "ab " * 32, None]:
            for key in ["supervisor_sha256", "original_seal"]:
                spec = dict(plan, scope="coarser", original_seal="b" * 64)
                spec[key] = digest
                (self.root / "plan.json").write_text(json.dumps(spec))
                with self.subTest(key=key, digest=digest), self.assertRaises(ValueError):
                    n1.freeze(self.root)

    @mock.patch.object(n1, "SEEDS", ())
    def test_trace_checksum(self):
        plan = self.plan()
        trace = next(iter(plan["controls"]["E"]["positive"].values()))
        trace["sha256"] = "f" * 64
        (self.root / "plan.json").write_text(json.dumps(plan))
        with self.assertRaisesRegex(ValueError, "independent evidence"):
            n1.freeze(self.root)

    @mock.patch.object(n1, "SEEDS", ())
    def test_inventory_fields(self):
        self.plan()
        for name, bad in dict(
            graph=[{"sha256": x} for x in (int("1" * 64), "A" * 64, "a" * 63, "z" * 64)],
            owners=[{"code": "other"}, {" ": "group"}],
            cache=[{"state": " "}, {"state": 1}],
            native=[{"imports": [None]}, {"imports": "lib"}, {"imports": [" "]}],
        ).items():
            for arm in "AE":
                path = self.root / "inputs" / arm / (name + ".json")
                valid = path.read_bytes()
                for data in bad:
                    path.write_text(json.dumps(data))
                    with self.subTest(arm=arm, name=name, data=data), self.assertRaises(ValueError):
                        n1.freeze(self.root)
                path.write_bytes(valid)

    def test_freeze_validates_both_arms(self):
        r = self.root
        plan = self.plan()
        with mock.patch.object(n1, "SEEDS", ()):
            n1.freeze(r)
            for name in ["graph", "cache", "native", "owners"]:
                path = r / "inputs" / "E" / (name + ".json")
                valid = path.read_bytes()
                for bad in ["{", "null", "{}"]:
                    path.write_text(bad)
                    with self.subTest(name=name, bad=bad), self.assertRaises(ValueError):
                        n1.freeze(r)
                path.write_bytes(valid)
            plan["controls"]["E"] = plan["controls"]["A"]
            (r / "plan.json").write_text(json.dumps(plan))
            with self.assertRaisesRegex(ValueError, "reused|wrong arm"):
                n1.freeze(r)

    def test_git_lock(self):
        (self.root / "A").mkdir()
        (self.root / "A" / "Cargo.lock").write_text(
            '[[package]]\nname="lib"\nversion="1"\nsource="git+fixture"'
        )
        with self.assertRaisesRegex(ValueError, "registry"):
            n1.check_locks(self.root)

    def test_meter_context(self):
        for op, req in [
            ("peak", dict(run_id=6, arm="E", seed=227, traversal=8, profile="release")),
            ("reserve", dict(run_id=6, arm="E", phase="release", profile="release")),
        ]:
            for key in [*req, "resolved"]:

                def reply(*args, input, **kwargs):
                    record = dict(json.loads(input), operation=op, resolved=True)
                    record[key] = False if key == "resolved" else "wrong"
                    return mock.Mock(stdout=json.dumps(record))

                with self.subTest(op=op, key=key), mock.patch(
                    "subprocess.run", side_effect=reply
                ), self.assertRaises(ValueError):
                    n1.meter("fixture", op, **req)

    def test_admission_call(self):
        bad = dict(demand=[4, 3, 2, 2], available=10, slots=2, admitted=True)
        with mock.patch.object(n1, "meter", return_value=bad), mock.patch(
            "subprocess.run"
        ) as spawn:
            with self.assertRaisesRegex(ValueError, "memory"):
                n1.build(
                    self.root,
                    self.root,
                    "dev",
                    dict(binary="bin", features=[]),
                    self.root,
                    "fixture",
                    dict(run_id=1, seed=211, arm="A"),
                )
            spawn.assert_not_called()

    def test_supervisor_denial(self):
        self.supervisor_denial()

    def supervisor_denial(self):
        decision = dict(demand=[1, 1, 1, 1], available=10, slots=2, admitted=False)
        with mock.patch.object(n1, "meter", return_value=decision), mock.patch(
            "subprocess.run", side_effect=AssertionError("spawned")
        ) as spawn:
            with self.assertRaisesRegex(ValueError, "denied"):
                n1.build(
                    self.root,
                    self.root,
                    "dev",
                    dict(binary="bin", features=[]),
                    self.root,
                    "fixture",
                    dict(run_id=1, seed=211, arm="A"),
                )
            spawn.assert_not_called()

    def controller(self, change=None, wrong_answer=False, ready=True, extra=False, status=0):
        context = dict(arm="E", run_id="new", seed=211)
        requests = self.root / "requests"
        requests.mkdir(exist_ok=True)
        out = pathlib.Path(tempfile.mkdtemp(dir=self.root))
        counts = dict(
            edit=10000, view=1024, batches=16, p=1024, gate=1, pin=2, dispatch=1, invalid_dispatch=0
        )
        intervals = dict(edit=3, view=4, p=5)
        stream = io.BytesIO(b"ready\n" if ready else b"waiting\n")
        stream.seek(0, 2)
        expected = []
        for i in range(13):
            (requests / f"211-{i}.bin").write_bytes(b"input")
            envelope = dict(
                context, phase="traverse", profile="release", traversal=i, traversal_id=f"{i:032x}"
            )
            expected.append(envelope)
            header = dict(envelope, calls=counts, copies=intervals, ipc=intervals, **intervals)
            if change and i == 5:
                header.update(change)
            stream.write(json.dumps(header).encode() + b"\n")
            stream.write((b"y\n" if wrong_answer and i == 5 else b"x\n") + b"x\n" * 12049)
        if extra:
            stream.write(b"extra")
        stream.seek(0)
        with mock.patch("subprocess.Popen") as popen, mock.patch.object(
            n1, "oracle", return_value=[b"x"] * 12050
        ), mock.patch("time.monotonic_ns", side_effect=[1, 2]), mock.patch.object(
            n1.uuid, "uuid4", side_effect=[mock.Mock(hex=e["traversal_id"]) for e in expected]
        ), mock.patch.object(
            n1, "meter", return_value={"tree": 6}
        ) as meter:
            child = popen.return_value.__enter__.return_value
            child.stdout = stream
            child.wait.return_value = status
            _, observations = n1.traverse(
                self.root / "bin", self.root, 211, out, "fixture", context
            )
            return (
                expected,
                child.stdin.write.call_args_list,
                meter.call_args_list,
                n1.warm(observations),
            )

    def test_controller_context(self):
        for key, value in dict(
            arm="A",
            run_id="old",
            profile="dev",
            seed=212,
            traversal=5.0,
            traversal_id=f"{4:032x}",
            phase="dev",
        ).items():
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "stale traversal"):
                self.controller({key: value})

    def test_peak_per_traversal(self):
        expected, writes, peaks, warm = self.controller()
        self.assertEqual(warm, dict(edit=3, view=4, p=5, tree=6))
        self.assertEqual(peaks, [mock.call("fixture", "peak", **e) for e in expected])
        sent = io.BytesIO(b"".join(call.args[0] for call in writes))
        for envelope in expected:
            self.assertEqual(json.loads(sent.readline()), envelope)
            self.assertEqual(sent.read(13), (5).to_bytes(8, "little") + b"input")
        self.assertFalse(sent.read())

    def test_ordered_comparison_in_traverse(self):
        with self.assertRaisesRegex(ValueError, "ordered record 0 differs"):
            self.controller(wrong_answer=True)

    def test_invocations_in_traverse(self):
        with self.assertRaisesRegex(ValueError, "wrong path counts"):
            self.controller({"calls": {}})

    def test_meter_rejects_replay_of_identical_request(self):
        replies = []

        def reply(*args, input, **kwargs):
            if not replies:
                replies.append(dict(json.loads(input), operation="peak", resolved=True, tree=4))
            return mock.Mock(stdout=json.dumps(replies[0]))

        with mock.patch("subprocess.run", side_effect=reply):
            self.assertEqual(n1.meter("fixture", "peak", traversal=3)["tree"], 4)
            with self.assertRaises(ValueError):
                n1.meter("fixture", "peak", traversal=3)

    def test_rebound_require(self):
        def checked(condition, reason):
            if not reason:
                raise ValueError("missing reason")
            if not condition:
                raise ValueError(reason)

        with mock.patch.object(n1, "require", checked), self.assertRaisesRegex(
            AssertionError, "rebound require"
        ):
            self.reviewed_refusal_sites()

    def reviewed_refusal_sites(self):
        # Discover guard sites from the source so adding one requires a fixture.
        tree = ast.parse(pathlib.Path(n1.__file__).read_text())
        functions = {f.name: f for f in tree.body if isinstance(f, ast.FunctionDef)}
        self.assertEqual(len(functions), sum(isinstance(n, ast.FunctionDef) for n in tree.body))
        for symbol in REVIEWED_FUNCTIONS | {"int", "bytes"}:
            expected = {"Path": pathlib.Path, "Fraction": Fraction}.get(
                symbol, getattr(builtins, symbol, None)
            )
            self.assertIs(
                getattr(n1, symbol, getattr(builtins, symbol, None)), expected, f"shadowed {symbol}"
            )
        for symbol in REVIEWED_MODULES:
            self.assertIs(getattr(n1, symbol), sys.modules[symbol], f"shadowed {symbol}")
        pending = ["freeze", "main", "run"]
        visited = set()
        required = set()
        raises = set()
        while pending:
            name = pending.pop()
            if name in visited:
                continue
            visited.add(name)
            code = getattr(n1, name).__code__
            self.assertEqual(
                (code.co_filename, code.co_firstlineno, code.co_name),
                (n1.__file__, functions[name].lineno, name),
                f"rebound {name}",
            )
            nodes = list(ast.walk(functions[name]))
            methods = REVIEWED_METHODS.get(name, ())
            check_references(functions[name], functions.keys())
            for node in nodes:
                site = (node.lineno, node.col_offset) if hasattr(node, "lineno") else None
                if isinstance(node, ast.Raise):
                    raises.add(site)
                if not isinstance(node, ast.Call):
                    continue
                if isinstance(node.func, ast.Attribute):
                    method = ast.unparse(node.func)
                    self.assertIn(
                        method, methods, f"unreviewed external call {method} in {name} at {site}"
                    )
                    continue
                self.assertIsInstance(node.func, ast.Name, f"indirect call at {site}")
                callee = node.func.id
                if callee in {"sorted", "max", "min"}:
                    self.assertFalse(node.keywords, f"unreviewed callback at {site}")
                if callee == "require":
                    required.add(site)
                # Record each guard site and review the helper's own body too.
                if callee in functions:
                    pending.append(callee)
                else:
                    self.assertIn(
                        callee, REVIEWED_FUNCTIONS, f"unreviewed call {callee} in {name} at {site}"
                    )
        required.update(raises)
        return required, raises

    def test_freeze_refusal_coverage(self):
        required, raises = self.reviewed_refusal_sites()
        refused = set()

        def position(frame):
            # Python 3.11+ exposes the executing instruction's AST span.
            span = inspect.getframeinfo(frame, context=0).positions
            return span.lineno, span.col_offset

        def trace(frame, event, arg):
            if (
                event == "call"
                and frame.f_code is n1.require.__code__
                and not frame.f_locals["condition"]
            ):
                refused.add(position(frame.f_back))
            if raises and frame.f_code.co_filename == n1.__file__:
                if event == "exception" and (site := position(frame)) in raises:
                    refused.add(site)
                frame.f_trace_lines = False
                return trace
            return None

        previous = sys.gettrace()
        try:
            sys.settrace(trace)
            with self.assertRaisesRegex(ValueError, "^missing reason$"):
                n1.require(True, "")
            self.freeze_refusals()
            self.run_refusals()
            self.arm_refusals()
            self.measurement_refusals()
        finally:
            sys.settrace(previous)
        self.assertFalse(required - refused, f"untested refusal sites: {sorted(required-refused)}")

    @mock.patch.object(n1, "SEEDS", ())
    def freeze_refusals(self):
        root = self.root
        plan = self.plan()
        supervisor = root / "A/code"
        plan["supervisor_sha256"] = n1.digest_file(supervisor)
        path = root / "plan.json"
        path.write_text(json.dumps(plan))
        seal, _ = n1.freeze(root)

        def reject(reason):
            with self.assertRaisesRegex(ValueError, reason):
                n1.freeze(root)

        def invalid_file(file, data, reason):
            valid = file.read_bytes()
            try:
                file.write_bytes(data)
                reject(reason)
            finally:
                file.write_bytes(valid)

        def invalid_plan(spec, reason):
            invalid_file(path, json.dumps(spec).encode(), reason)

        invalid_plan([], "invalid plan")
        for field, value, reason in [
            ("owners", "group", "owners"),
            ("owners", [], "owners"),
            ("owners", ["group", " "], "owners"),
            ("scope", "unknown", "scope"),
            ("scope", "coarser", "original_seal"),
            ("original_seal", "bad", "original_seal"),
            ("bodies", [], "pairs"),
            ("bodies", [["", "code"]], "invalid frozen"),
            ("bodies", [[str(supervisor), "code"]], "must be relative"),
            ("bodies", [["../E/code", "code"]], "unconfined"),
            ("binary", "../bin", "binary"),
            ("compiler", " ", "compiler"),
            ("features", ["x,y"], "features"),
            ("supervisor_sha256", "F" * 64, "supervisor_sha256"),
            ("controls", {}, "arm controls"),
        ]:
            with self.subTest(field=field, value=value):
                invalid_plan(dict(plan, **{field: value}), reason)
        invalid_file(root / "E/code", b"different", "different pure")
        for attr, flag, reason in [
            ("is_symlink", True, "symlink"),
            ("is_file", False, "unexpected input"),
        ]:
            original = getattr(pathlib.Path, attr)
            with mock.patch.object(
                pathlib.Path, attr, lambda p: flag if p == path else original(p)
            ):
                reject(reason)

        lock = '[[package]]\nname="unit"\nversion="1"\nsource="{}"\nchecksum="{}"'
        for source, checksum, reason in [
            ("git+x", "a" * 64, "registry"),
            ("registry+x", "bad", "checksums"),
            ("registry+x", "a" * 64, "locks differ"),
        ]:
            invalid_file(root / "E/Cargo.lock", lock.format(source, checksum).encode(), reason)
        target = root / "A/target"
        target.mkdir()
        try:
            reject("populated target")
        finally:
            target.rmdir()
        base = root / "inputs/E"
        for patch in ["leaf.diff", "public.diff"]:
            invalid_file(base / patch, b"", "missing")
        for filename, value, reason in [
            ("graph", {}, "inventory"),
            ("graph", {"sha256": 1}, "graph digest"),
            ("owners", {"code": "other"}, "module owner"),
            ("native", {"imports": [1]}, "native imports"),
            ("cache", {"state": " "}, "cache state"),
        ]:
            invalid_file(base / (filename + ".json"), json.dumps(value).encode(), reason)
        closures = base / "closures.json"
        for phase, value, reason in [
            ("noop", ["dirty"], "no-op"),
            ("leaf", [], "did not rebuild"),
            ("public", "target", "invalid closure"),
            ("public", [""], "invalid closure"),
        ]:
            invalid_file(
                closures, json.dumps(dict(n1.read(closures), **{phase: value})).encode(), reason
            )
        # Freeze uses one list as both arguments. Exercise the mismatch at the
        # helper boundary with two independently valid closures.
        with self.assertRaisesRegex(ValueError, "wrong invalidation"):
            n1.invalidations("leaf", ["expected"], ["other"])

        role = "positive"
        name = next(iter(n1.POSITIVE))
        for field, value, reason in [
            ("sha256", "bad", "invalid trace digest"),
            ("sha256", "a" * 64, "independent evidence"),
            ("outcome", "refused", "independent evidence"),
        ]:
            bad = copy.deepcopy(plan)
            bad["controls"]["E"][role][name][field] = value
            invalid_plan(bad, reason)
        bad = copy.deepcopy(plan)
        del bad["controls"]["E"][role][name]
        invalid_plan(bad, "missing controls")
        bad["controls"]["E"][role][name] = plan["controls"]["A"][role][name]
        invalid_plan(bad, "reused control")
        for field, value in [
            ("arm", "A"),
            ("name", "unknown"),
            ("outcome", "refused"),
            ("observation", None),
        ]:
            with self.subTest(trace=field):
                bad = copy.deepcopy(plan)
                entry = bad["controls"]["E"][role][name]
                file = root / entry["file"]
                valid = file.read_bytes()
                data = json.loads(valid)
                if value is None:
                    del data[field]
                else:
                    data[field] = value
                try:
                    file.write_text(json.dumps(data))
                    entry["sha256"] = n1.digest_file(file)
                    invalid_plan(bad, "wrong arm or control observation")
                finally:
                    file.write_bytes(valid)

        with mock.patch.object(n1, "digest_tree", side_effect=[seal, "b" * 64]):
            reject("changed during freeze")
        with mock.patch.object(
            sys,
            "argv",
            [
                "n1",
                "run",
                str(root),
                "--seal",
                "b" * 64,
                "--supervisor",
                str(supervisor),
                "--out",
                str(root.parent),
            ],
        ), mock.patch.object(n1, "run", side_effect=AssertionError("started run")):
            with self.assertRaisesRegex(ValueError, "reviewed seal"):
                n1.main()
        self.assertEqual(n1.freeze(root)[0], seal)
        session = dict(
            guest_enforced=True, deadline_enforced=True, drained=True, within_ceiling=True
        )
        with tempfile.TemporaryDirectory() as out, mock.patch.object(
            n1, "meter", return_value=session
        ), mock.patch("subprocess.check_output", return_value=plan["compiler"]):
            invalidated = base / "leaf.diff"
            valid = invalidated.read_bytes()
            try:
                invalidated.write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "frozen files changed"):
                    n1.run(root, seal, plan, supervisor, pathlib.Path(out) / "results")
            finally:
                invalidated.write_bytes(valid)
        self.oracle_refusals(invalid_file)

    @mock.patch.object(n1, "SEEDS", (211,))
    def oracle_refusals(self, invalid_file):
        root = self.root
        (root / "requests").mkdir()
        (root / "answers").mkdir()
        suffixes = [json.dumps([k, i, o, "ff"])[1:] for k, o, i in n1.workload()]
        for i in range(13):
            (root / f"requests/211-{i}.bin").write_bytes(b"request")
            (root / f"answers/211-{i}.jsonl").write_text(
                "".join(f"[211,{i},{row}\n" for row in suffixes)
            )
        n1.freeze(root)
        answer = root / "answers/211-0.jsonl"
        invalid_file(root / "requests/211-0.bin", b"", "missing")
        invalid_file(answer, b"", "missing")
        first, rest = answer.read_bytes().split(b"\n", 1)
        invalid_file(answer, rest, "incomplete")
        row = json.loads(first)
        for bad in [[212, *row[1:]], [*row, "extra"], [*row[:5], ""]]:
            invalid_file(answer, json.dumps(bad).encode() + b"\n" + rest, "invalid oracle")

    def run_refusals(self):
        root = self.root
        plan = n1.read(root / "plan.json")
        supervisor = root / "A/code"
        seal = n1.digest_tree(root)
        session = dict(
            guest_enforced=True, deadline_enforced=True, drained=True, within_ceiling=True
        )

        def exercise(bad):
            def arm_run(root, seed, arm, spec, out, supervisor):
                out.mkdir()
                for i in range(13):
                    changed = bad == "answers" and (seed, arm, i) == (211, "E", 0)
                    (out / f"{i}.jsonl").write_bytes(b"changed" if changed else b"answer")
                return dict.fromkeys(n1.LIMITS, 1)

            with tempfile.TemporaryDirectory() as directory, mock.patch.object(
                n1, "arm_run", side_effect=arm_run
            ), mock.patch.object(
                n1, "meter", return_value=dict(session, **({bad: False} if bad in session else {}))
            ), mock.patch(
                "subprocess.check_output",
                return_value="changed" if bad == "compiler" else plan["compiler"],
            ):
                out = root / "results" if bad == "output" else pathlib.Path(directory) / "results"
                program = root / "plan.json" if bad == "supervisor" else supervisor
                return n1.run(root, seal, plan, program, out)

        self.assertTrue(exercise(None))
        for bad, reason in [
            ("supervisor", "unreviewed supervisor"),
            ("output", "outside the freeze"),
            ("compiler", "compiler changed"),
            ("guest_enforced", "containment"),
            ("deadline_enforced", "deadline"),
            ("answers", "arm outputs differ"),
            ("drained", "missing drain"),
            ("within_ceiling", "ceiling"),
        ]:
            with self.subTest(run=bad), self.assertRaisesRegex(ValueError, reason):
                exercise(bad)

    def arm_refusals(self):
        root = self.root
        plan = n1.read(root / "plan.json")
        base = root / "inputs/A"
        graph = b"tree"
        (base / "graph.json").write_text(json.dumps(dict(sha256=hashlib.sha256(graph).hexdigest())))
        final = dict(
            native=n1.read(base / "native.json"),
            release_peak=1,
            disk=1,
            host_units=["unit"],
            target_units=["unit"],
            link_map="map",
            leaked_workers=0,
            unauthorized=0,
            bad_dispatches=0,
            lost_receipts=0,
            disagreements=0,
        )

        def build(src, target, phase, *args):
            target.mkdir(exist_ok=True)
            if phase == "release":
                (target / "release").mkdir()
                (target / "release" / plan["binary"]).write_bytes(b"bin")
            return {"ns": 1}

        def exercise(bad):
            started = dict(cache={} if bad == "cache" else n1.read(base / "cache.json"))
            finish = final.copy()
            if bad in finish:
                finish[bad] = 1 if finish[bad] == 0 else None
            observations = [dict(edit=1, view=1, p=1, tree=1)] * 13
            with tempfile.TemporaryDirectory() as out, mock.patch.object(
                n1, "meter", side_effect=[started, finish]
            ), mock.patch(
                "subprocess.check_output", return_value=b"wrong" if bad == "graph" else graph
            ), mock.patch(
                "subprocess.run"
            ), mock.patch.object(
                n1, "build", side_effect=build
            ), mock.patch.object(
                n1, "traverse", return_value=(1, observations)
            ):
                return n1.arm_run(root, 211, "A", plan, pathlib.Path(out) / "A", "fixture")

        self.assertEqual(exercise(None)["disk"], 1)
        with self.assertRaisesRegex(ValueError, "unresolved measurement"):
            exercise("release_peak")
        for bad in [
            "cache",
            "graph",
            "native",
            "host_units",
            "target_units",
            "link_map",
            "leaked_workers",
            "unauthorized",
            "bad_dispatches",
            "lost_receipts",
            "disagreements",
        ]:
            with self.subTest(arm=bad), self.assertRaisesRegex(
                ValueError, bad if bad not in final or final[bad] != 0 else "authority"
            ):
                exercise(bad)

    def measurement_refusals(self):
        def wrong_operation(*args, input, **kwargs):
            record = dict(json.loads(input), operation="reserve", resolved=True, tree=1)
            return mock.Mock(stdout=json.dumps(record))

        with mock.patch("subprocess.run", side_effect=wrong_operation), self.assertRaisesRegex(
            ValueError, "unresolved peak evidence"
        ):
            n1.meter("fixture", "peak")
        costs = {pair: dict.fromkeys(n1.LIMITS, 1) for pair in n1.schedule()}
        for field, kwargs, reason in [
            ("ready", dict(ready=False), "readiness"),
            ("extra", dict(extra=True), "extra output"),
            ("exit", dict(status=7), "failed controller"),
            (
                "copies",
                dict(change={"copies": dict(edit=-1, view=4, p=5)}),
                "unresolved measurement",
            ),
            ("ipc", dict(change={"ipc": dict(edit=-1, view=4, p=5)}), "unresolved measurement"),
            ("context", dict(change={"arm": "A"}), "stale traversal"),
            ("calls", dict(change={"calls": {}}), "path counts"),
            ("ordered", dict(wrong_answer=True), "ordered record"),
        ]:
            with self.subTest(controller=field), self.assertRaisesRegex(ValueError, reason):
                self.controller(**kwargs)
        with self.assertRaisesRegex(ValueError, "record count"):
            n1.compare([b"row"], [])
        with self.assertRaisesRegex(ValueError, "five pairs"):
            n1.costs(dict(list(costs.items())[1:]))
        costs[211, "A"]["edit"] = 0
        with self.assertRaisesRegex(ValueError, "unresolved edit"):
            n1.costs(costs)
        with self.assertRaisesRegex(ValueError, "warmups"):
            n1.warm([dict(edit=1, view=1, p=1, tree=1)] * 12)
        for demand, slots, reason in [
            ([1] * 3, 2, "reservations"),
            ([1] * 4, 1, "slots"),
            ([-1, 1, 1, 1], 2, "unresolved"),
            ([3] * 4, 2, "memory"),
        ]:
            with self.assertRaisesRegex(ValueError, reason):
                n1.admit(demand, 10, 2, slots)
        with mock.patch(
            "subprocess.run", return_value=mock.Mock(stdout=b"{}")
        ), self.assertRaisesRegex(ValueError, "unresolved peak"):
            n1.meter("fixture", "peak")
        self.supervisor_denial()
