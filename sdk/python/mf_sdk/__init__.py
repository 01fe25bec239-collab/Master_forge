"""Write Master Forge designs in Python. Uses the standard library only."""

import json
import math
import os
import re
import struct
import subprocess


# The wire record limit also bounds each helper line, including its newline.
MAX_BYTES = 16 * 1024 * 1024


class Refused(ValueError):
    """The draft was refused. No revision was selected."""


def _argument(x):
    if type(x) is int:
        return str(x)
    if type(x) in (str, type(None)):
        return x
    if type(x) in (tuple, list):
        return [_argument(item) for item in x]
    if type(x) is bytes:
        return x.hex()
    raise TypeError("scalar boundary: " + type(x).__name__)


def _unique_object(fields):
    result = {}
    for key, value in fields:
        if key in result:
            raise ValueError("duplicate reply field")
        result[key] = value
    return result


def _u32(text):
    if type(text) is not str or not re.fullmatch(r"0|[1-9][0-9]{0,9}", text):
        raise ValueError("expected canonical u32")
    number = int(text)
    if number >= 1 << 32:
        raise ValueError("outside u32")
    return number


def _result(calls, args, value, data, helper):
    name = args[0]
    kind = "describe" if name == "describe" else calls.get(name)
    if kind == "unit" and value is None:
        return None
    if kind == "u32":
        result = _u32(value)
        if name != "count" or args[1:] == [value]:
            return result
    if kind is not None and kind not in ("unit", "u32"):
        # Give Rust the actual received line. Do not re-encode JSON or
        # interpret any wire records here.
        checked = subprocess.run([helper, "--check-reply", kind], input=data, capture_output=True)
        if checked.returncode == 0 and checked.stdout == b"ok\n":
            if kind in ("submit", "diff_submit") and isinstance(value, str):
                return bytes.fromhex(value)
            return value
    raise ValueError("unexpected helper result for " + name)


class Builder:
    """A local draft. Use as a context manager to close the helper."""

    def __init__(self, helper=None):
        self._closed = False
        try:
            self._helper = helper or os.environ["MF_SDK_HELPER"]
            self._process = subprocess.Popen(
                [self._helper],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            )
        except (OSError, KeyError) as exc:
            raise Refused("cannot start helper") from exc
        try:
            self._calls = {}
            self._calls = self._send(["describe"])
        except Refused:
            self.close()
            raise

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        if self._closed:
            return
        self._closed = True
        for pipe in (self._process.stdin, self._process.stdout):
            try:
                pipe.close()
            except OSError:
                pass
        self._process.wait()

    def _send(self, args):
        if self._closed:
            raise Refused("helper closed")
        try:
            line = (json.dumps(args, separators=(",", ":")) + "\n").encode()
            if len(line) > MAX_BYTES:
                raise ValueError("oversized request")
            if self._process.stdin.write(line) != len(line):
                raise ValueError("short write")
            self._process.stdin.flush()
            data = self._process.stdout.readline(MAX_BYTES + 1)
            if len(data) > MAX_BYTES or not data.endswith(b"\n"):
                raise ValueError("incomplete or oversized response")
            reply = json.loads(data.decode("utf-8"), object_pairs_hook=_unique_object)
            if type(reply) is not dict or len(reply) != 1:
                raise ValueError("invalid response")
            if "ok" in reply:
                return _result(self._calls, args, reply["ok"], data, self._helper)
            if type(reply.get("error")) is not str:
                raise ValueError("invalid response")
        except (OSError, ValueError, TypeError, RecursionError) as exc:
            self.close()
            raise Refused("helper protocol: " + str(exc)) from exc
        raise Refused(reply["error"])

    def __getattr__(self, name):
        if name not in self._calls:
            raise AttributeError(name)

        def call(*args):
            values = []
            for i, arg in enumerate(args):
                if name == "scan" and i == 4 and type(arg) is bool:
                    values.append(arg)
                elif name == "constant" and i == 1:
                    if type(arg) is str:
                        values.append(arg)
                    elif type(arg) is float:
                        if math.isnan(arg):
                            raise Refused("use eight hexadecimal digits for NaN")
                        try:
                            values.append(struct.pack(">f", arg).hex())
                        except (OverflowError, struct.error) as exc:
                            raise Refused("outside f32 range") from exc
                    else:
                        raise Refused("constant requires float or hexadecimal text, got " + type(arg).__name__)
                elif name == "count" and type(arg) is not int:
                    raise TypeError("scalar boundary: " + type(arg).__name__)
                else:
                    values.append(_argument(arg))
            return self._send([name] + values)

        return call

    def submit(self):
        """Return the frame to send. Raises Refused if a node is never read."""
        return self._send(["submit"])

    def answer(self, frame):
        """Reply field form (test_form) is test only, until air-se/3. Never store it or use it as an identity."""
        return self._send(["answer", frame.hex()])

    @staticmethod
    def _exchange(harness, frame):
        return subprocess.run([harness], input=frame, capture_output=True, check=True).stdout

    def validate(self, harness=None):
        """Return the same test-only form and ordered root as answer()."""
        return self.answer(self._exchange(harness or os.environ["MF_PROPOSAL_HARNESS"], self.submit()))

    def withdraw(self):
        self._send(["withdraw"])

    def apply_json(self, call):
        return self._send(json.loads(call))

    def regenerate(self, lang="python"):
        return self._send(["source", lang])

    def reopen(self, source, lang="python"):
        self._send(["reopen", lang, source])

    def annotations(self):
        """Map (region, definition, result) to the current design's labels.

        Scratch labels stay in regenerated source until their nodes become reachable.
        """
        return {
            (int(region), int(definition), int(result)): {
                "name": name, "comment": comment, "layout": layout,
            }
            for region, definition, result, name, comment, layout in self._send(["annotations"])
        }

    def diff(self, source, lang="python", harness=None):
        """Compare with a checked source. Validate the current draft first.

        Without an ordered root on both sides the design needs a recheck.
        """
        harness = harness or os.environ.get("MF_PROPOSAL_HARNESS")
        if not harness:
            return self._send(["diff", lang, source])
        result = self._send(["diff_submit", lang, source])
        if isinstance(result, dict):  # W2-Q15.3, unfinished baseline
            return result
        return self._send(["diff_answer", self._exchange(harness, result).hex()])

    def library(self):
        return self._send(["library"])
