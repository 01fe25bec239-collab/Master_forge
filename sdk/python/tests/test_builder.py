import datetime
import io
import json
from contextlib import contextmanager
from unittest.mock import Mock, patch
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
        flag = b.guard(v, 2)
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


@contextmanager
def reply_line(data):
    # Use the real helper schema and change only the received line.
    with Builder() as b:
        b.close()
        b._closed = False
        b._process = Mock(stdin=io.BytesIO(), stdout=io.BytesIO(data))
        yield b


UNREAD = "^node 1 is never read; use it or remove it$"


class Cases(unittest.TestCase):
    def test_an_unread_node_is_refused_by_its_draft_number(self):
        with Builder() as b:
            t = b.tensor("f32", None, [])
            x = b.input(t, 0)
            b.region([], [x])
            source = b.regenerate()
            before = b.validate()
            dead = b.input(t, 1)
            self.assertEqual(dead, 1)
            for leave in (b.submit, b.validate):
                with self.assertRaisesRegex(Refused, UNREAD):
                    leave()
            # A comparison checks its baseline, so that is refused too.
            draft = b.regenerate()
            with Builder() as other:
                other.reopen(source)
                self.assertEqual(other.validate(), before)
                with self.assertRaisesRegex(Refused, UNREAD):
                    other.diff(draft)
            b.region([], [x, dead])
            b.validate()

    def test_preserve_possible_axis_faults(self):
        for op, word, expected in [
            ("roll", 256, "abc871c08b67d8759ac77680cb9c3c78d552a72da023f8afa1b813c16e4e4a17"),
            ("reduce_max", 1, "abea937b73d89394ae63c279c0b8700c6791e1323be61cbbcda19afef59de8de"),
        ]:
            with self.subTest(op=op), Builder() as b:
                t = b.tensor("f32", None, [b.variable("T")])
                x = b.input(t, 0)
                result = t if op == "roll" else b.tensor("f32", None, [])
                y = b.op(op, result, word, [x])
                b.region([], [x])
                with self.assertRaisesRegex(Refused, UNREAD):
                    b.submit()
                b.region([], [y])
                self.assertEqual(b.validate()["root"], expected)
        with Builder() as b:
            t = b.tensor("f32", None, [b.literal(3)])
            x = b.input(t, 0)
            b.region([], [x])
            b.validate()
            b.op("roll", t, 256, [x])
            with self.assertRaisesRegex(Refused, UNREAD):
                b.validate()

    def test_unused_checked_integer_arithmetic(self):
        for name, count in [("add", 2), ("sub", 2), ("mul", 2), ("neg", 1), ("square", 1)]:
            for element in ("i32", "u8", "f32"):
                with self.subTest(name=name, element=element), Builder() as b:
                    t = b.scalar(element, None)
                    x = b.input(t, 0)
                    b.region([], [x])
                    b.validate()
                    y = b.op(name, t, 0, [x] * count)
                    with self.assertRaisesRegex(Refused, UNREAD):
                        b.submit()
                    b.region([], [y])
                    b.validate()

    def test_a_slot_declares_kind_class_and_writing_direction(self):
        for direction, reverse, fits in [
            (None, True, True), ("forward", False, True), ("forward", True, False),
            ("backward", True, True), ("backward", False, False),
        ]:
            with self.subTest(direction=direction, reverse=reverse), Builder() as b:
                steps = b.variable("T")
                item = b.tensor("f32", None, [])
                xs = b.tensor("f32", None, [steps])
                body = b.region([item, item], [b.param(item, 0)])
                y = b.scan(item, body, steps, 0, reverse, 1, [b.input(item, 0), b.input(xs, 1)])
                b.slot(y, "memory", "scanstate")
                if direction:
                    b.writes(y, 1, 0, direction)
                b.region([], [y])
                with Builder() as copy:
                    copy.reopen(b.regenerate())
                    for draft in (b, copy):
                        if fits:
                            self.assertIsNone(draft.validate()["root"])
                        else:
                            with self.assertRaisesRegex(Refused, "writing direction"):
                                draft.validate()

    def test_a_submitted_design_carries_its_licence(self):
        with Builder() as b:
            entry = next(e for e in b.library() if e["name"] == "leaky")
            b.mechanism(entry["name"], entry["reference"], entry["licence"])
            frame = b.submit()
        self.assertIn(entry["licence"].encode(), frame)
        self.assertIn(bytes.fromhex(entry["reference"]), frame)

    def test_add(self):
        with Builder() as b:
            ty = b.tensor("f32", None, [b.variable("T")])
            b.region([], [b.op("add", ty, 0, [b.input(ty, 0), b.input(ty, 1)])])
            self.assertEqual(b.validate()["root"], "41d7325edb042d6981b035e69cf0ef42e903ae7e7708ef6103c60a9c30592c52")

    # W2-Q15.3 and architecture 1703, 1711 apply with or without a harness.
    def test_diff_rechecks_an_unfinished_reopened_baseline(self):
        import os
        with Builder() as b:
            t = b.tensor("f32", None, [])
            x = b.input(t, 0)
            source = b.regenerate()
            b.region([], [x])
            self.assertIsNotNone(b.validate()["root"])
            for editorial in (False, True):
                if editorial:
                    b.annotate(x, "input", "", "")
                expected = {"semantic": True, "editorial": editorial, "floors": []}
                self.assertEqual(b.diff(source, harness=os.environ["MF_PROPOSAL_HARNESS"]), expected)
                with patch.dict(os.environ, {"MF_PROPOSAL_HARNESS": ""}):
                    self.assertEqual(b.diff(source), expected)
            with self.assertRaises(Refused):
                b.diff("invalid source")

    def test_input_labels_follow_operand_positions(self):
        def build(b, reverse, moved):
            t = b.tensor("f32", None, [])
            inputs = {i: b.input(t, i) for i in ((1, 0) if reverse else (0, 1))}
            b.annotate(inputs[int(moved)], "image", "source", "5,1")
            b.region([], [b.op("add", t, 0, [inputs[0], inputs[1]])])
            b.validate()

        with Builder() as original:
            build(original, False, False)
            for moved in (False, True):
                with self.subTest(moved=moved), Builder() as b:
                    build(b, True, moved)
                    self.assertEqual(b.annotations(), {
                        (0, 2 if moved else 1, 0): {"name": "image", "comment": "source", "layout": "5,1"}
                    })
                    for lang in ("rust", "python"):
                        self.assertEqual(b.diff(original.regenerate(lang), lang), {
                            "semantic": False, "editorial": moved, "floors": []
                        })

    def test_diff_uses_the_ordered_root(self):
        with Builder() as b:
            t = b.tensor("f32", None, [])
            x = b.input(t, 0)
            b.region([], [x])
            base = b.regenerate()
            self.assertTrue(b.diff(base)["semantic"])
            b.validate()
            self.assertEqual(b.diff(base), {"semantic": False, "editorial": False, "floors": []})
            b.annotate(x, "label", "note", "layout")
            self.assertEqual(b.diff(base), {"semantic": False, "editorial": True, "floors": []})
            b.region([], [b.op("neg", t, 0, [x])])
            b.validate()
            self.assertEqual(b.diff(base), {"semantic": True, "editorial": True, "floors": []})
            b.reopen(base)
            self.assertTrue(b.diff(base)["semantic"])
            b.validate()
            self.assertFalse(b.diff(base)["semantic"])
            b.floor(t, "f16")
            self.assertIsNone(b.validate()["root"])
            self.assertEqual(b.diff(base), {"semantic": True, "editorial": False, "floors": []})

    def test_diff_does_not_consume_a_pending_validation(self):
        import os
        with Builder() as b:
            t = b.tensor("f32", None, [])
            b.region([], [b.input(t, 0)])
            source = b.regenerate("rust")
            harness = os.environ["MF_PROPOSAL_HARNESS"]
            reply = subprocess.run([harness], input=b.submit(), capture_output=True, check=True)
            self.assertTrue(b.diff(source, "rust")["semantic"])
            self.assertIsNotNone(b.answer(reply.stdout)["root"])
            with patch.dict(os.environ, {"MF_PROPOSAL_HARNESS": ""}):
                self.assertTrue(b.diff(source, "rust")["semantic"])
                self.assertFalse(b.diff(source, "rust", harness)["semantic"])
            with self.assertRaisesRegex(Refused, "no comparison pending"):
                b._send(["diff_answer", reply.stdout.hex()])

    def re_envelope(self, frame, submission):
        # Only the 16-byte request ID changes between sessions.
        for record in (frame, submission):
            self.assertEqual(record[4:8], bytes.fromhex("08011210"))
        return frame[:8] + submission[8:24] + frame[24:]

    def check_manifest(self, builder, case, edited):
        command = ["cargo", "run", "--offline", "--locked", "-q", "-p", "mf-sdk",
                   "--example", "design", "--", str(case), "--verify"]
        if edited:
            command.append("--edit")
        rust = subprocess.run(command, cwd=ROOT, capture_output=True)
        self.assertEqual(rust.returncode, 0, rust.stderr)
        submission = builder.submit()
        self.assertNotEqual(submission[8:24], rust.stdout[8:24])
        self.assertEqual(submission, self.re_envelope(rust.stdout, submission))

    def test_routes(self):
        for case in range(1, 6):
            with self.subTest(case=case), Builder() as b:
                v = model(b, case)
                self.check_manifest(b, case, False)
                original = b.validate()
                self.assertIsNone(original["root"])
                self.assertIn("no root", original["note"])
                base = b.regenerate()
                b.annotate(0, 'x")\nraise Exception() #', "comment\nnext", "5,1")
                # Unencodable types require a recheck even with identical proposals.
                self.assertEqual(b.diff(base), {"semantic": True, "editorial": True, "floors": []})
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
                self.assertEqual(b.diff(base), {"semantic": True, "editorial": True, "floors": []})
                self.check_manifest(b, case, True)
                b.withdraw()
                with self.assertRaisesRegex(Refused, "cancel"):
                    b.submit()

    def test_join(self):
        with Builder() as b:
            a = b.tensor("f32", None, [])
            flag = b.scalar("bool", None)
            yes = b.region([], [b.input(a, 1)])
            no = b.region([], [b.input(flag, 2)])
            out = b.branch(a, yes, no, [b.input(flag, 0)])
            b.region([], [out])
            with self.assertRaisesRegex(Refused, "branch join"):
                b.validate()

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
                submission = b.submit()
                frame = (ROOT / "schemas" / "recorded" / (name + ".bin")).read_bytes()
                with self.assertRaisesRegex(Refused, reason):
                    b.answer(self.re_envelope(frame, submission))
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

    def test_exact_constant(self):
        import struct
        payload = struct.unpack(">d", bytes.fromhex("7ff8000000000001"))[0]
        for bad in (10000000, "+1+2+3+4", 1e300, payload):
            with self.subTest(bad=bad), Builder() as b:
                t = b.tensor("f32", None, [])
                with self.assertRaises(Refused):
                    b.constant(t, bad)
        with Builder() as b:
            t = b.tensor("f32", None, [])
            b.region([], [b.constant(t, "7fc00001")])
            b.validate()

    def test_helper_framing(self):
        for reply in [b'{"ok":"99"}', b'{"ok":', b'{}\n', b'[]\n', b'\xff\n', b'{"ok":"not-a-number"}\n']:
            with self.subTest(reply=reply), reply_line(reply) as b:
                with self.assertRaises(Refused):
                    b.count(9)
                b._process.wait.assert_called_once()
        with Builder() as b:
            with self.assertRaises(Refused):
                b.tuple([0] * 4300000)

    def test_bound_guard(self):
        with Builder() as b:
            t = b.tensor("f32", "f16", [b.literal(2)])
            self.assertIsInstance(b.guard(t, 2), int)

    def test_isolated_requests(self):
        import os

        def submit(b, square):
            t = b.tensor("f32", None, [])
            x = b.input(t, 0)
            b.region([], [b.op("square", t, 0, [x]) if square else x])
            return subprocess.run([os.environ["MF_PROPOSAL_HARNESS"]],
                                  input=b.submit(), capture_output=True, check=True).stdout

        with Builder() as a, Builder() as b:
            first = submit(a, False)
            second = submit(b, True)
            with self.assertRaisesRegex(Refused, "wrong request"):
                b.answer(first)
            self.assertNotEqual(a.answer(first)["root"], b.answer(second)["root"])
        with Builder() as restarted:
            current = submit(restarted, False)
            with self.assertRaisesRegex(Refused, "wrong request"):
                restarted.answer(first)
            restarted.answer(current)

    def test_invalid_reply_values(self):

        digest = b"0" * 64
        for call, reply in [
            (lambda b: b.count(9), b'{"ok":"4294967296"}'),
            (lambda b: b.count(9), b'{"ok":"0009"}'),
            (lambda b: b.count(9), b'{"ok":null}'),
            (lambda b: b.count(9), b'{"ok":"11","ok":"10"}'),
            (lambda b: b.count(9), b'{"ok":"11","ok":"9"}'),
            (lambda b: b.literal(1), b'{"ok":"00"}'),
            (lambda b: b.literal(1), b'{"ok":"4294967296"}'),
            (lambda b: b.literal(1), b'{"ok":null}'),
            (lambda b: b.count(9), b'{"ok":"10"}'),
            (lambda b: b.submit(), b'{"ok":""}'),
            (lambda b: b.submit(), b'{"ok":"0100000001"}'),
            (lambda b: b.answer(b""), b'{"ok":{"root":"ok"}}'),
            (lambda b: b.answer(b""), b'{"ok":{"form":"00","root":null,"note":null}}'),
            (lambda b: b.answer(b""), b'{"ok":{"form":"%s","root":null,"note":null}}' % digest),
            (lambda b: b.answer(b""), b'{"ok":{"form":"%s","root":"%s","note":"why"}}' % (digest, digest)),
            (lambda b: b.answer(b""), b'{"ok":{"form":"%s","root":"%s","note":null,"note":null}}' % (digest, digest)),
            (lambda b: b.floor(0, "f32"), b'{"ok":"1"}'),
        ]:
            with self.subTest(reply=reply), reply_line(reply + b'\n') as b:
                with self.assertRaises(Refused):
                    call(b)

    def test_special_replies_use_wire_contract(self):
        with Builder() as b:
            entries = b.library()
            t = b.tensor("f32", None, [])
            b.region([], [b.input(t, 0)])
            frame = b.submit()
        damaged = (24).to_bytes(4, "little") + frame[4:26] + b"\x01\x00"
        for call, value in [
            (lambda b: b.submit(), damaged.hex()),
            (lambda b: b.annotations(), [["0", "01", "0", "x", "", ""]]),
            (lambda b: b.annotations(), [["0", "1", "0", "x", "", ""]] * 2),
            (lambda b: b.annotations(), [["0", "1", "0", "x", None, ""]]),
            (lambda b: b.answer(b""), {"form": "0"*64, "root": None, "note": "z"*4097}),
            (lambda b: b.answer(b""), {"form": "0"*64, "root": None, "note": "\ud800"}),
            (lambda b: b._send(["diff", "python", ""]), {"semantic": True, "editorial": False, "floors": [["0", "999999999", "14"]]}),
            # W2-Q15.3 never permits an immediate "unchanged" reply.
            (lambda b: b._send(["diff_submit", "python", ""]), {"semantic": False, "editorial": False, "floors": []}),
            (lambda b: b._send(["diff_submit", "python", ""]), {"semantic": True, "editorial": "no", "floors": []}),
            (lambda b: b._send(["diff_answer", ""]), {"semantic": True, "editorial": False, "floors": [["0", "12", "14"]]}),
            (lambda b: b.library(), [dict(entries[0], equivalents=[None])] + entries[1:]),
        ]:
            line = json.dumps({"ok": value}).encode() + b"\n"
            with self.subTest(call=call), reply_line(line) as b:
                with self.assertRaises(Refused):
                    call(b)
        answer = {"form": "0"*64, "root": None, "note": "é"*2048}
        with reply_line(json.dumps({"ok": answer}).encode() + b"\n") as b:
            self.assertEqual(b.answer(b""), answer)
