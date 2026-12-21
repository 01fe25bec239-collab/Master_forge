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


def _proposal(text):
    if type(text) is not str or not re.fullmatch("[0-9a-fA-F]+", text):
        raise ValueError("invalid proposal frame")
    frame = bytes.fromhex(text)
    # mf-wire v1 output envelope: length, version, LE128 request ID,
    # length-delimited proposal (tag 28). Rust validates the design.
    if (len(frame) <= 27 or int.from_bytes(frame[:4], "little") != len(frame) - 4
            or frame[4:8] != b"\x08\x01\x12\x10" or frame[24:26] != b"\xe2\x01"):
        raise ValueError("invalid proposal envelope")
    size = 0
    for index, byte in enumerate(frame[26:30]):
        size |= (byte & 127) << (7 * index)
        if byte < 128:
            if byte and size == len(frame) - 27 - index:
                return frame
            break
    raise ValueError("invalid proposal length")


def _digest(text):
    return type(text) is str and re.fullmatch("[0-9a-fA-F]{64}", text)


def _result(calls, args, value):
    name = args[0]
    if name == "describe":
        if (type(value) is dict and value and all(k.isidentifier() and v in ("u32", "unit")
                                                 for k, v in value.items())):
            return value
    elif name == "submit":
        return _proposal(value)
    elif name == "answer":
        if type(value) is dict and set(value) == {"form", "root", "note"} and _digest(value["form"]):
            root, note = value["root"], value["note"]
            if (_digest(root) and note is None) or (root is None and type(note) is str and note):
                return value
    elif name == "source" and type(value) is str:
        return value
    elif name == "diff" and type(value) is dict and set(value) == {"semantic", "editorial", "floors"}:
        if type(value["semantic"]) is bool and type(value["editorial"]) is bool and type(value["floors"]) is list:
            for change in value["floors"]:
                if type(change) is not list or len(change) != 3:
                    raise ValueError("invalid floor change")
                _u32(change[0])
                for floor in change[1:]:
                    if floor is not None:
                        _u32(floor)
            return value
    elif name == "library" and type(value) is list:
        for item in value:
            if (type(item) is not dict or not _digest(item.get("reference"))
                    or not all(type(item.get(k)) is str for k in ("name", "contract", "paper", "licence"))
                    or type(item.get("equivalents")) is not list):
                raise ValueError("invalid library entry")
            _u32(item.get("version"))
        return value
    elif name in ("reopen", "withdraw") or calls.get(name) == "unit":
        if value is None:
            return None
    elif calls.get(name) == "u32":
        result = _u32(value)
        if name != "count" or args[1:] == [value]:
            return result
    raise ValueError("unexpected helper result for " + name)


class Builder:
    """A local draft. Use as a context manager to close the helper."""

    def __init__(self, helper=None):
        self._closed = False
        try:
            self._process = subprocess.Popen(
                [helper or os.environ["MF_SDK_HELPER"]],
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
                return _result(self._calls, args, reply["ok"])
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
        return self._send(["submit"])

    def answer(self, frame):
        return self._send(["answer", frame.hex()])

    def validate(self, harness=None):
        reply = subprocess.run(
            [harness or os.environ["MF_PROPOSAL_HARNESS"]],
            input=self.submit(), capture_output=True, check=True,
        )
        return self.answer(reply.stdout)

    def withdraw(self):
        self._send(["withdraw"])

    def apply_json(self, call):
        return self._send(json.loads(call))

    def regenerate(self, lang="python"):
        return self._send(["source", lang])

    def reopen(self, source, lang="python"):
        self._send(["reopen", lang, source])

    def diff(self, source, lang="python"):
        return self._send(["diff", lang, source])

    def library(self):
        return self._send(["library"])
