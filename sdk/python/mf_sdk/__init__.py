"""Write Master Forge designs in Python. Uses the standard library only."""

import json
import os
import struct
import subprocess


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
        self._process = subprocess.Popen(
            [helper or os.environ["MF_SDK_HELPER"]],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        )
        self._calls = self._send(["describe"])

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        self._process.stdin.close()
        self._process.stdout.close()
        self._process.wait()

    def _send(self, args):
        line = (json.dumps(args, separators=(",", ":")) + "\n").encode()
        self._process.stdin.write(line)
        self._process.stdin.flush()
        data = self._process.stdout.readline()
        if not data:
            raise Refused("helper exited")
        reply = json.loads(data)
        if "error" in reply:
            raise Refused(reply["error"])
        return reply["ok"]

    def __getattr__(self, name):
        if name not in self._calls:
            raise AttributeError(name)

        def call(*args):
            values = []
            for i, arg in enumerate(args):
                if name == "scan" and i == 4 and type(arg) is bool:
                    values.append(arg)
                elif name == "constant" and i == 1 and type(arg) is float:
                    values.append(struct.pack(">f", arg).hex())
                elif name == "count" and type(arg) is not int:
                    raise TypeError("scalar boundary: " + type(arg).__name__)
                else:
                    values.append(_argument(arg))
            result = self._send([name] + values)
            return None if result is None else int(result)

        return call

    def submit(self):
        return bytes.fromhex(self._send(["submit"]))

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
