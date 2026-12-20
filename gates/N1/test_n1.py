"""Untimed contract checks. Never build or launch a measured arm here."""

import copy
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
                n1.evidence(root, spec)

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
