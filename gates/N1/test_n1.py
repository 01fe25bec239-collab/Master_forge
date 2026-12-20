"""Untimed contract checks. Never build or launch a measured arm here."""

import copy
import io, json
from unittest import mock
from fractions import Fraction
import pathlib
import tempfile
import unittest

import n1


class Harness(unittest.TestCase):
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
                    f'[[package]]\nname="unit"\nversion="1"\nsource="registry+x"\nchecksum="{arm}"'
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

    def test_freeze_validates_both_arms(self):
        r = self.root
        plan = dict(owners=["group"], scope="original", bodies=[["code", "code"]], controls={})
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

    def test_invocations_in_traverse(self):
        (self.root / "requests").mkdir()
        (self.root / "requests/211-0.bin").write_bytes(b"request")
        header = dict(seed=211, traversal=0, calls={})
        with mock.patch("subprocess.Popen") as popen, mock.patch.object(
            n1, "oracle", return_value=[b"x"] * 12050
        ), mock.patch("time.monotonic_ns", side_effect=[1, 2]):
            child = popen.return_value.__enter__.return_value
            child.stdout = io.BytesIO(
                b"ready\n" + json.dumps(header).encode() + b"\n" + b"x\n" * 12050
            )
            with self.assertRaisesRegex(ValueError, "wrong path counts"):
                n1.traverse(
                    self.root / "bin",
                    self.root,
                    211,
                    self.root,
                    "fixture",
                    dict(run_id=1, seed=211, arm="A"),
                )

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
