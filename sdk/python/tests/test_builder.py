import datetime
import subprocess
import unittest
from pathlib import Path
from mf_sdk import Builder, Refused

ROOT = Path(__file__).resolve().parents[3]


def model(b, case):
    two = b.literal(2)
    v = b.tensor("f32", "f16", [two])
    x = b.input(v, 0)
    if case == 1:
        weight = b.weight(v, 7, 0)
        y = b.op("mul", v, 0, [x, weight])
        b.region([], [b.op("mul", v, 0, [y, weight])])
    elif case == 2:
        s = b.tensor("f32", "f16", [])
        state = b.state(s)
        prior = b.state_in(state, "sum")
        total = b.op("add", s, 0, [b.param(s, 0), b.param(s, 1)])
        body = b.region([s, s], [total, total])
        reset = b.constant(s, 0.0)
        pair = b.tuple([s, v])
        run = b.scan(pair, body, two, 0, False, 1, [reset, x])
        end = b.op("proj", s, 0, [run])
        ys = b.op("proj", v, 1, [run])
        saved = b.state_out(state, "sum", prior, end, 1)
        key = b.input(b.key("threefry2x32", 1), 41)
        b.region([], [ys, saved, key])
    elif case == 3:
        b.guard(v, 2)
        flag = b.input(b.scalar("bool", None), 1)
        z = b.param(v, 0)
        inc = b.op("add", v, 0, [z, b.constant(v, 1.0)])
        yes = b.region([v], [inc])
        no = b.region([v], [z])
        b.region([], [b.branch(v, yes, no, [flag, x])])
    elif case == 4:
        w = b.weight(v, 7, 0)
        root = b.region([], [x, w])
        rule = b.region([v, v], [b.param(v, 1)])
        b.learning(root, None)
        tap = b.signal("tap", x, 0, v)
        slot = b.part(7, 0, "local")
        b.update(rule, [tap], [slot], [], None)
    elif case == 5:
        body = b.region([v], [b.param(v, 0)])
        calls = [b.call(v, body, 1, [x]) for _ in range(2)]
        for site, rule in zip(calls, (1, 2)):
            b.bind(site, bytes([rule]) * 32)
        b.learning(b.region([], calls), None)
    else:
        raise ValueError(case)
    return [v, s] if case == 2 else [v]


class Cases(unittest.TestCase):
    def test_add(self):
        with Builder() as b:
            ty = b.tensor("f32", None, [b.variable("T")])
            b.region([], [b.op("add", ty, 0, [b.input(ty, 0), b.input(ty, 1)])])
            self.assertEqual(b.validate()["root"], "41d7325edb042d6981b035e69cf0ef42e903ae7e7708ef6103c60a9c30592c52")

    def test_routes(self):
        for case in range(1, 6):
            with self.subTest(case=case), Builder() as b:
                v = model(b, case)
                original = b.validate()
                self.assertIsNone(original["root"])
                self.assertIn("no root", original["note"])
                rust = subprocess.run(
                    ["cargo", "run", "--offline", "--locked", "-q", "-p", "mf-sdk",
                     "--example", "design", "--", str(case)],
                    cwd=ROOT, capture_output=True, check=True,
                )
                self.assertEqual(b.submit(), rust.stdout)
                base = b.regenerate()
                b.annotate(0, 'x")\nraise Exception() #', "comment\nnext", "5,1")
                self.assertEqual(b.diff(base), {"semantic": False, "editorial": True, "floors": []})
                for lang in ("rust", "python"):
                    source = b.regenerate(lang)
                    b.reopen(source, lang)
                    self.assertEqual(source, b.regenerate(lang))
                    self.assertEqual(original, b.validate())
                with self.assertRaisesRegex(Refused, "Unsupported"):
                    b.regenerate("torch")
                b.floor(v[0], "f32")
                if case == 2:
                    with self.assertRaisesRegex(Refused, "match operand types"):
                        b.validate()
                    b.floor(v[1], "f32")
                self.assertNotEqual(original["form"], b.validate()["form"])
                self.assertTrue(b.diff(base)["floors"])
                b.withdraw()
                with self.assertRaisesRegex(Refused, "cancel"):
                    b.submit()

    def test_join(self):
        with Builder() as b:
            a = b.tensor("f32", None, [])
            flag = b.scalar("bool", None)
            yes = b.region([], [b.input(a, 1)])
            no = b.region([], [b.input(flag, 2)])
            with self.assertRaisesRegex(Refused, "branch join"):
                b.branch(a, yes, no, [b.input(flag, 0)])

    def test_boundaries(self):
        class Special(int):
            pass

        class Other(float):
            pass

        class Array:
            ndim = 0

        with Builder() as b:
            for item in [True, datetime.date.today(), Special(1), Other(1), Array(), 2.0]:
                with self.assertRaisesRegex(TypeError, type(item).__name__):
                    b.count(item)
            for n in (0, 4294967295):
                self.assertEqual(b.count(n), n)
            for n in (-1, 4294967296):
                with self.assertRaises(Refused):
                    b.count(n)
        for name, reason in [("old-generation", "2108"), ("permission-denied", "2109")]:
            with Builder() as b:
                model(b, 1)
                # JOIN recorded service refusal, no activation.
                frame = (ROOT / "schemas" / "recorded" / (name + ".bin")).read_bytes()
                with self.assertRaisesRegex(Refused, reason):
                    b.answer(frame)
        for name, args, why in [
            ("guard", [0, 5], "guard declaration"),
            ("dimension", ["mod", 0, None, 0], "dimension expression"),
            ("implementation", [99], "implementation resolution"),
        ]:
            with Builder() as b:
                model(b, 1)
                with self.assertRaisesRegex(Refused, why):
                    getattr(b, name)(*args)

    def test_library(self):
        with Builder() as reader:
            entries = reader.library()
        self.assertEqual(len(entries), 17)
        for entry in entries:
            with self.subTest(name=entry["name"]), Builder() as b:
                b.mechanism(entry["name"], entry["reference"], entry["licence"])
                original = b.validate()
                if entry["name"] == "rms":
                    self.assertEqual(original["root"], "feffe4420cb73b3b034e4bc6c71037fd7f73227c5001d5f7684f90318a31f5df")
                for lang in ("rust", "python"):
                    source = b.regenerate(lang)
                    self.assertIn(entry["licence"], source)
                    self.assertIn(entry["reference"], source)
                    b.reopen(source, lang)
                    self.assertEqual(b.validate(), original)
