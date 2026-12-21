"""Write Master Forge designs in Python. Uses the standard library only."""

import json
import math
import os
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
            self._calls = self._send(["describe"])
            if type(self._calls) is not list or not all(type(n) is str for n in self._calls):
                raise Refused("invalid helper description")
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
            reply = json.loads(data.decode("utf-8"))
            if type(reply) is not dict or len(reply) != 1:
                raise ValueError("invalid response")
            if "ok" in reply:
                result = reply["ok"]
                if args[0] in self.__dict__.get("_calls", ()) and result is not None:
                    if type(result) is not str or not result.isascii() or not result.isdecimal():
                        raise ValueError("invalid handle")
                    return int(result)
                if args[0] == "submit":
                    if type(result) is not str or any(c not in "0123456789abcdefABCDEF" for c in result):
                        raise ValueError("invalid frame")
                    return bytes.fromhex(result)
                return result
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
