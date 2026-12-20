"""Offline negative checks. Run on a private temporary copy, outside normal CI."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class CompiledInputs(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        root = Path(__file__).resolve().parents[3]
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.root = Path(temp.name)
        for name in (
            subprocess.check_output(["git", "ls-files", "-z"], cwd=root).decode().split("\0")
        ):
            if name:
                path = cls.root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(root / name, path)
        cls.env = dict(
            os.environ, CARGO_TARGET_DIR=str(cls.root / "target"), CARGO_NET_OFFLINE="true"
        )
        subprocess.run(["cargo", "xtask", "edges"], cwd=cls.root, env=cls.env, check=True)

    def plant(self, changes, reason):
        originals = {}
        try:
            for name, text in changes.items():
                path = self.root / name
                originals[path] = path.read_text() if path.exists() else None
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            result = subprocess.run(
                ["cargo", "xtask", "edges"],
                cwd=self.root,
                env=self.env,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
            )
            if reason is None:
                self.assertEqual(result.returncode, 0, result.stdout)
                return
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn(reason, result.stdout)
        finally:
            for path, text in originals.items():
                if text is None:
                    path.unlink()
                else:
                    path.write_text(text)

    def test_foreign_input(self):
        for target in ("src/bin", "tests", "examples", "benches"):
            with self.subTest(target=target):
                prefix = "../" if target == "src/bin" else ""
                self.plant(
                    {
                        "crates/mf-platform/src/tool.rs": "pub fn tool() {}",
                        f"crates/mf-client/{target}/foreign.rs": f'include!("{prefix}../../mf-platform/src/tool.rs"); fn main(){{tool();}}',
                    },
                    "forbidden mf-platform",
                )

    def test_non_rlib_library(self):
        manifest = "crates/mf-client/Cargo.toml"
        self.plant(
            {
                manifest: (self.root / manifest).read_text() + '\n[lib]\ncrate-type=["cdylib"]\n',
                "crates/mf-platform/src/tool.rs": "pub fn tool(){}",
                "crates/mf-client/src/lib.rs": '#[path="../../mf-platform/src/tool.rs"] pub mod tool;',
            },
            "forbidden mf-platform",
        )

    def test_restricted_modules(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        self.plant(
            {
                base + "gen.rs": "pub use mf_platform::store;",
                base + "lib.rs": lib.replace("verify/mod.rs", "gen.rs"),
            },
            "mf_verify",
        )
        self.plant(
            {base + "lib.rs": lib + "pub mod compiler {pub use mf_platform::store;}"}, "compiler"
        )
        self.plant(
            {
                base + "lib.rs": lib + "pub mod compiler;",
                base + "compiler.rs": "pub use mf_platform::store;",
            },
            "compiler",
        )
        self.plant(
            {
                base + "verify/mod.rs": '#[cfg(test)] include!("../generated.rs");',
                base + "generated.rs": "pub use mf_platform::store;",
            },
            "mf_verify",
        )
        self.plant(
            {
                base
                + "research/mod.rs": '#[path="../../../mf-platform/src/tool.rs"] pub mod tool;',
                "crates/mf-platform/src/tool.rs": "pub fn tool(){}",
            },
            "mf_research",
        )

    def test_daemon_targets(self):
        daemon = "crates/mf-daemon/"
        self.plant({daemon + "src/main.rs": "fn main() {}"}, None)
        for target in (
            "src/main.rs",
            "src/bin/tool.rs",
            "tests/tool.rs",
            "examples/tool.rs",
            "benches/tool.rs",
        ):
            with self.subTest(target=target):
                self.plant(
                    {
                        daemon
                        + target: "pub mod compiler { pub use mf_platform::store; } fn main() {}"
                    },
                    "compiler",
                )

    def test_daemon_module_inputs(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        bad = "pub use mf_platform::store;"
        self.plant(
            {
                base + "lib.rs": lib + 'pub mod compiler; include!("extra.inc");',
                base + "compiler.rs": "pub fn checked() {}",
                base + "extra.inc": 'pub const TEXT: &str = r#"// mod compiler { }"#;',
                base + "main.rs": "fn main() { mf_daemon::compiler::checked(); }",
            },
            None,
        )
        for label, extra, files, reason in [
            (
                "included",
                'include!("generated.rs");',
                {"generated.rs": "pub mod compiler {" + bad + "}"},
                "compiler",
            ),
            (
                "nested",
                "pub mod outer;",
                {"outer.rs": "pub mod compiler;", "outer/compiler.rs": bad},
                "compiler",
            ),
            (
                "path",
                "pub mod outer;",
                {"outer.rs": '#[path="compiler.rs"] pub mod helper;', "compiler.rs": bad},
                "compiler",
            ),
            (
                "relocated",
                "pub mod outer;",
                {
                    "outer.rs": '#[path="other/compiler.rs"] pub mod helper;',
                    "other/compiler.rs": bad,
                },
                "compiler",
            ),
            (
                "raw",
                'include!("extra.inc");',
                {"extra.inc": "pub mod /* label */ r#compiler {" + bad + "}"},
                "compiler",
            ),
            (
                "verify",
                "pub mod outer;",
                {"outer.rs": "pub mod mf_verify {" + bad + "}"},
                "mf_verify",
            ),
            (
                "research",
                "pub mod outer;",
                {"outer.rs": "pub mod mf_research {" + bad + "}"},
                "mf_research",
            ),
        ]:
            with self.subTest(label=label):
                self.plant(
                    {base + "lib.rs": lib + extra, **{base + k: v for k, v in files.items()}},
                    reason,
                )

    def test_alternate_module_inputs(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        for directory in ("research", "verify"):
            with self.subTest(directory=directory):
                self.plant(
                    {
                        base
                        + "lib.rs": lib
                        + f'pub mod extra {{ include!("{directory}/hidden.inc"); }}',
                        base + directory + "/hidden.inc": "pub use mf_platform::store;",
                    },
                    "mf_" + directory,
                )

    def test_release_lint(self):
        self.plant(
            {
                "crates/mf-client/src/lib.rs": "#[cfg(not(debug_assertions))] pub unsafe fn release_only() {}"
            },
            "unsafe",
        )


if __name__ == "__main__":
    unittest.main()
