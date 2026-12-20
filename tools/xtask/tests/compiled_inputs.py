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
        # The system can give a path through a link.
        cls.root = Path(temp.name).resolve()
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
                # Other packages are built on this one, so it keeps its content.
                if name == "crates/mf-air/src/lib.rs" and originals[path] not in text:
                    text = originals[path] + "\n" + text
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
                "crates/mf-client/src/lib.rs": 'include!("../../mf-platform/src/tool.rs");',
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
                base + "research/mod.rs": 'include!("../../../mf-platform/src/tool.rs");',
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

    def test_daemon_unresolved_forms(self):
        base = "crates/mf-daemon/"
        lib = (self.root / base / "src/lib.rs").read_text()
        cargo = base + "Cargo.toml"
        lock = (self.root / "Cargo.lock").read_text()
        start = lock.index('name = "mf-daemon"')
        pos = lock.index("]", start)
        macro_dep = {
            cargo: (self.root / cargo).read_text() + "\nprost-derive.workspace = true\n",
            "Cargo.lock": lock[:pos] + ' "prost-derive",\n' + lock[pos:],
        }
        for target in ["src/lib.rs", "src/bin/probe.rs", "tests/probe.rs"]:
            prefix = lib if target == "src/lib.rs" else "fn main() {}\n"
            data = str(Path(base + target).parent / "fixture.inc")
            for case, text, extra, reason in [
                (
                    "macro",
                    "macro_rules! declare { ($n:ident) => {pub mod $n {pub use mf_platform::store;}} } declare!(compiler);",
                    {},
                    "macro_rules",
                ),
                (
                    "path",
                    '#[path="fixture.inc"] pub mod extra;',
                    {data: "pub fn allowed() {}"},
                    "path",
                ),
                (
                    "cfg_attr",
                    '#[cfg_attr(all(), path="fixture.inc")] pub mod extra;',
                    {data: "pub fn allowed() {}"},
                    "path",
                ),
                (
                    "dynamic",
                    'include!(concat!("fixture", ".inc"));',
                    {data: "pub fn allowed() {}"},
                    "literal",
                ),
                ("proc", "pub use prost_derive::Message;", macro_dep, "proc-macro"),
            ]:
                with self.subTest(case=case, target=target):
                    self.plant({base + target: prefix + text, **extra}, reason)

    def test_approved_root_bindings(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        self.plant({base + "lib.rs": lib}, None)
        for folder in ["research", "verify"]:
            pair = f'#[path = "{folder}/mod.rs"]\npub mod mf_{folder};'
            for name, files in [
                (
                    "redirect",
                    {"lib.rs": lib.replace(folder + "/mod.rs", "other.rs"), "other.rs": ""},
                ),
                ("duplicate", {"lib.rs": lib + "pub mod extra;", "extra.rs": pair}),
                ("other target", {"main.rs": pair + "fn main(){}"}),
                ("renamed", {"lib.rs": lib.replace("mod mf_" + folder, "mod other")}),
            ]:
                with self.subTest(folder=folder, name=name):
                    self.plant({base + k: v for k, v in files.items()}, "path")

    def test_daemon_data_inputs(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        for macro, ty, data in [
            ("include_bytes", "&[u8]", "/*"),
            ("include_str", "&str", "mod compiler {}"),
        ]:
            for file in ["data.txt", "tutorial.rs"]:
                with self.subTest(macro=macro, file=file):
                    self.plant(
                        {
                            base + "lib.rs": lib + f'pub const DATA: {ty} = {macro}!("{file}");',
                            base + file: data,
                        },
                        None,
                    )
        self.plant(
            {
                base + "lib.rs": lib + 'include!("first.inc");',
                base + "first.inc": 'include!("second.inc");',
                base + "second.inc": "pub mod compiler {}",
            },
            "compiler",
        )

    def test_restricted_data(self):
        base = "crates/mf-daemon/src/verify/"
        self.plant(
            {
                base + "mod.rs": 'pub const TEXT: &str = include_str!("tutorial.rs");',
                base + "tutorial.rs": "mod compiler { pub use mf_platform::store; }",
            },
            None,
        )

    def test_daemon_macro_imports(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        allowed = """
        pub mod module { pub struct A; pub struct B; }
        pub use module::{A,B};
        use std::cmp::Ordering;
        use std::println;
        use core::concat as join_strings;
        use std::arch::{asm as assembly};
        use core::mem::size_of; use core::module_path;
        use std::{vec::{Vec},env::{args},path::Path};
        use std::collections::{BTreeMap, BTreeSet};
        use self::module::A as Local;
        use crate::{A as Other, B as Another};
        pub mod canon { pub const MAPPING_CHECKS: usize = 1; }
        pub mod outer { pub mod inner {
            use super::*;
            use super::super::canon::MAPPING_CHECKS;
            use super::super::{A as First, B as Second};
        }}
        """
        self.plant({base + "lib.rs": lib + allowed}, None)
        air = "crates/mf-air/src/lib.rs"
        exported = (
            self.root / air
        ).read_text() + "\n#[macro_export] macro_rules! emit_probe { () => { 0 } }"
        for code in [
            "use std::include;",
            "use core::include_str as load;",
            "use std::{include_bytes as load};",
            "use std::*;",
            "use core::{cmp::Ordering, *};",
            "use mf_air::*;",
            "use mf_air::emit_probe as format;",
            "use mf_air::{emit_probe as join};",
            "use mf_air::emit_probe as Debug;",
            "use mf_air::emit_probe as inline;",
            "#[macro_use] extern crate mf_air;",
            "#[macro_use] mod local {}",
        ]:
            with self.subTest(code=code):
                self.plant({base + "lib.rs": lib + code, air: exported}, "macro")

    def test_daemon_macro_expansion(self):
        base = "crates/mf-daemon/"
        lib = (self.root / base / "src/lib.rs").read_text()
        for target in ["src/lib.rs", "src/bin/tool.rs", "tests/tool.rs"]:
            prefix = lib if target == "src/lib.rs" else "fn main() {}\n"
            for code in [
                "macro_rules! declare { ($word:tt, $name:ident) => {pub $word $name {pub use mf_platform::store;}} } declare!(mod, compiler);",
                'use std::include as embed; embed!("frag.inc");',
                'use std::{include as embed}; embed!(concat!("fr","ag.inc"));',
                'use std::include_str as include; const DATA:&str=include!("frag.inc");',
            ]:
                with self.subTest(target=target, code=code):
                    self.plant(
                        {
                            base + target: prefix + code,
                            str(
                                Path(base + target).parent / "frag.inc"
                            ): "pub mod compiler {pub use mf_platform::store;}",
                        },
                        "macro",
                    )

    def test_daemon_literal_paths(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        for macro, prefix in [
            ("include", ""),
            ("include_str", "pub const S:&str="),
            ("include_bytes", "pub const B:&[u8]="),
        ]:
            for arg in [
                r'"\x66rag.inc"',
                r'"fra\u{67}.inc"',
                'r"frag.inc"',
                'r#"frag.inc"#',
                'concat!("frag",".inc")',
            ]:
                with self.subTest(macro=macro, arg=arg):
                    self.plant(
                        {
                            base + "lib.rs": lib + f"{prefix}{macro}!({arg});",
                            base + "frag.inc": "pub fn item() {}",
                        },
                        "plain string literal",
                    )

    def test_daemon_data_paths(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        for name in ["compiler/menu.txt", "compiler.rs", "compiler/mod.rs"]:
            with self.subTest(name=name):
                self.plant(
                    {
                        base + "lib.rs": lib + f'pub const S:&str=include_str!("{name}");',
                        base + name: "/* mod compiler { }",
                    },
                    None,
                )
        self.plant(
            {
                "crates/mf-daemon/tests/cells.rs": 'pub const CELLS:&[u8]=include_bytes!("cells.bin");',
                "crates/mf-daemon/tests/cells.bin": "/* macro_rules! cells {}",
            },
            None,
        )

    def test_daemon_invocations(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        air = "crates/mf-air/src/lib.rs"
        orig = (self.root / air).read_text()
        # A direct export exercises daemon bindings without a forbidden include alias.
        paste = "#[macro_export] macro_rules! paste { ($path:literal) => {pub fn generated(){}} }"
        draw = "#[macro_export] macro_rules! draw { () => {pub fn generated(){}} }"
        for dep, code, reason in [
            (paste, 'use mf_air::paste; paste!("piece.rs");', "macro"),
            (paste, 'use mf_air::paste as output; output!("piece.rs");', "macro"),
            (paste, "pub mod x {pub use mf_air::paste as join;} pub use self::x::join;", "macro"),
            (draw, "use mf_air as air; use self::air::*; draw!();", "glob"),
            (draw, "use mf_air as air; use crate::air::*;", "glob"),
            (draw, "mf_air::draw!();", "macro"),
            (paste, 'mf_air::paste!("piece.rs");', "macro"),
            ("", 'mod x {pub use std::format;} fn probe(){let _=crate::x::format!("x");}', "macro"),
            # The compiler already refuses this, a unit test covers the rule.
            ("", "extern crate alloc as std;", "`std`"),
            ("", "mod std {}", "shadows"),
            ("", "use std::fmt::Debug as D; #[derive(D)] pub struct Example;", "derive"),
            ("", "#[derive(std::fmt::Debug)] pub struct Example;", "derive"),
            (
                "",
                "use std::fmt::Debug as D; #[cfg_attr(all(),derive(D))] pub struct Example;",
                "derive",
            ),
            ("", "#[cfg_attr(any(),custom)] pub struct Example;", "attribute"),
        ]:
            with self.subTest(code=code):
                self.plant(
                    {
                        air: orig + "\n" + dep,
                        base + "lib.rs": lib + code,
                        base + "piece.rs": "pub mod compiler {pub use mf_platform::store;}",
                    },
                    reason,
                )

    def test_daemon_ordinary_items(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        air = "crates/mf-air/src/lib.rs"
        orig = (self.root / air).read_text()
        for code in [
            "pub use std::fs::write; pub use std::fmt::format;",
            "std::thread_local! { static A: u8 = 1; } pub fn f() { ::core::assert!(true); }",
            "pub mod x { pub fn join(){} pub fn format(){} } pub fn f(){x::join();x::format();}",
            "pub mod x { pub fn render(){} } pub use x::render;",
            "pub fn r#use() {} pub fn f(){ r#use(); }",
            "pub mod inner { pub fn f(){} } use self::inner::f;",
            "#[derive(Debug,Clone,Copy,PartialEq,Eq,PartialOrd,Ord,Hash,Default)] pub struct Example;",
        ]:
            with self.subTest(code=code):
                self.plant(
                    {
                        air: orig + "\n#[macro_export] macro_rules! render { () => { 42 } }",
                        base + "lib.rs": lib + code,
                    },
                    None,
                )

    def test_rust_data_conflicts(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        for cfg in ["", "#[cfg(any())]"]:
            for source in ["pub mod both;", 'include!("both.rs");']:
                for data in ["include_str", "include_bytes"]:
                    ty = "str" if data == "include_str" else "[u8]"
                    with self.subTest(cfg=cfg, source=source, data=data):
                        self.plant(
                            {
                                base
                                + "lib.rs": lib
                                + cfg
                                + source
                                + f'pub const TEXT:&{ty}={data}!("both.rs");',
                                base + "both.rs": "/*" if cfg else "pub fn allowed(){}",
                            },
                            "file used as both Rust and data",
                        )
        self.plant(
            {
                base
                + "lib.rs": lib
                + '#[cfg(any())] pub mod compiler; pub const X:&str=include_str!("compiler.rs");',
                base + "compiler.rs": "/*",
            },
            "file used as both Rust and data",
        )
        air = "crates/mf-air/src/"
        self.plant(
            {
                air + "lib.rs": 'pub const TEXT:&str=include_str!("book.txt");',
                air + "book.txt": "macro_export /*",
            },
            None,
        )

    def test_workspace_lock_data(self):
        for macro, ty in [("include_str", "str"), ("include_bytes", "[u8]")]:
            with self.subTest(macro=macro):
                self.plant(
                    {
                        "crates/mf-check/legacy/tests/identity.rs": f'pub const DATA:&{ty}={macro}!("../../../../Cargo.lock");'
                    },
                    None,
                )
        self.plant(
            {
                "crates/mf-daemon/src/main.rs": '#[cfg(any())] include!("../../../Cargo.lock"); fn main(){}'
            },
            "Cargo.lock",
        )

    def test_daemon_restricted_bindings(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        air = "crates/mf-air/src/lib.rs"
        original = (self.root / air).read_text()
        # A direct export exercises daemon bindings without a forbidden include alias.
        paste = "#[macro_export] macro_rules! paste { ($path:literal) => {pub fn generated(){}} }"
        draw = "#[macro_export] macro_rules! join { () => { pub fn generated(){} } }"
        for cfg in ["", "#[cfg(any())]"]:
            with self.subTest(cfg=cfg):
                self.plant(
                    {
                        air: original + paste,
                        base
                        + "lib.rs": lib
                        + "pub mod x {pub use mf_air::paste;"
                        + cfg
                        + 'pub fn paste(){}} pub use self::x::paste as join; join!("piece.rs");',
                        base + "piece.rs": "pub mod compiler {pub use mf_platform::store;}",
                    },
                    "import under another name",
                )
        self.plant(
            {
                air: original + draw,
                base
                + "lib.rs": lib
                + "#[cfg(any())] pub mod air {} use mf_air as air; use self::air::*; join!();",
            },
            "glob",
        )
        for item in ["pub mod format {}", "pub union format {pub n:u32}", "pub fn format() {}"]:
            with self.subTest(item=item):
                self.plant(
                    {base + "lib.rs": lib + f"pub mod x {{ {item} }} pub use self::x::format;"},
                    "import under another name",
                )
        self.plant(
            {
                base
                + "lib.rs": lib
                + "mod x {pub fn join(){}} use self::x::join as join_paths; pub fn f(){join_paths()}"
            },
            None,
        )
        self.plant({base + "lib.rs": lib + "pub mod x {} use crate::x::*;"}, "glob")

    def test_workspace_file_roles(self):
        base = "crates/mf-daemon/src/"
        lib = (self.root / base / "lib.rs").read_text()
        conflict = "file used as both Rust and data"
        for order in ["mod one; mod two;", "mod two; mod one;"]:
            with self.subTest(order=order):
                self.plant(
                    {
                        base + "lib.rs": lib + order,
                        base + "one.rs": 'pub const DATA:&str=include_str!("both.rs");',
                        base + "two.rs": '#[cfg(any())] include!("both.rs");',
                        base + "both.rs": "/*",
                    },
                    conflict,
                )
        self.plant(
            {
                base
                + "lib.rs": lib
                + '#[cfg(any())] pub mod unused; pub const DATA:&str=include_str!("unused/both.rs");',
                base + "unused.rs": "pub mod both;",
                base + "unused/both.rs": "/*",
            },
            conflict,
        )
        air = "crates/mf-air/src/"
        for cfg in ["", "#[cfg(any())]"]:
            with self.subTest(cfg=cfg):
                self.plant(
                    {
                        air
                        + "lib.rs": cfg
                        + 'pub mod both; pub const DATA:&str=include_str!("both.rs");',
                        air + "both.rs": "pub fn f(){}",
                    },
                    conflict,
                )
        self.plant(
            {
                air + "lib.rs": '#[cfg(any())] include!("source.inc");',
                air + "source.inc": 'include!("both.inc");',
                air + "both.inc": "pub fn f(){}",
                base
                + "lib.rs": lib
                + 'pub const DATA:&[u8]=include_bytes!("../../mf-air/src/both.inc");',
            },
            conflict,
        )
        for owner in ["mf-air", "mf-client"]:
            with self.subTest(owner=owner):
                self.plant(
                    {
                        f"crates/{owner}/src/lib.rs": '#[cfg(any())] include!("../../../Cargo.lock");'
                    },
                    "Cargo.lock",
                )
        self.plant(
            {air + "lib.rs": '#[cfg(any())] include!(concat!("a", "b"));'}, "plain string literal"
        )
        self.plant(
            {
                base + "lib.rs": lib + "#[cfg(any())] mod outer;",
                base + "outer.rs": 'include!("../../../Cargo.lock");',
            },
            "Cargo.lock",
        )

    def test_workspace_path_attributes(self):
        base = "crates/mf-air/src/"
        for name, code in [
            (
                "platform_inline",
                '#[cfg_attr(windows, path="win")] pub mod backend {pub mod codec;} pub const EXAMPLE:&str=include_str!("backend/codec.rs");',
            ),
            (
                "condinline",
                '#[cfg_attr(any(), path="alt")] pub mod outer {pub mod inner;} pub const TEXT:&str=include_str!("outer/inner.rs");',
            ),
            ("condlock", '#[cfg_attr(any(), path="alt")] pub mod outer {pub mod inner;}'),
            ("condcalc", '#[cfg_attr(any(), path="alt")] pub mod outer {pub mod inner;}'),
            (
                "doubleinline",
                '#[cfg_attr(any(), path="alt")] #[cfg_attr(all(),path="active")] pub mod outer {pub mod inner;} pub const TEXT:&str=include_str!("active/inner.rs");',
            ),
            (
                "raw_cfgattr",
                '#[r#cfg_attr(all(), path="abc.inc")] pub mod foo; pub const DATA:&str=include_str!("abc.inc");',
            ),
            (
                "nested",
                '#[cfg_attr(any(),cfg_attr(all(),r#path="alt"))] pub mod outer {pub mod inner;}',
            ),
            ("plain", '#[path="abc.inc"] pub mod foo;'),
        ]:
            with self.subTest(name=name):
                inner = {
                    "condlock": '#[cfg(any())] include!("../../../../Cargo.lock");',
                    "condcalc": 'pub const A:&str=include_str!(concat!("a",".txt"));',
                }.get(name, "pub fn f(){}")
                self.plant(
                    {
                        base + "lib.rs": code,
                        base + "outer/inner.rs": inner,
                        base + "outer/a.txt": "hi",
                        base + "backend/codec.rs": "pub fn parse(){}",
                        base + "win/codec.rs": "pub fn parse(){}",
                        base + "active/inner.rs": "pub fn f(){}",
                        base + "abc.inc": "pub fn f(){}",
                    },
                    "unapproved #[path]",
                )

    def test_workspace_include_bindings(self):
        base = "crates/mf-air/src/"
        for name, code in [
            (
                "aliasdual",
                'use std::include as load; load!("x.inc"); pub const X:&str=include_str!("x.inc");',
            ),
            (
                "aliasdata",
                'use std::include_bytes as bytes; pub mod both; pub const DATA:&[u8]=bytes!("both.rs");',
            ),
            ("aliascalc", 'use std::include as load; load!(concat!("x", ".inc"));'),
            (
                "aliaslock_clean",
                'pub use std::include as load; #[cfg(any())] load!("../../../Cargo.lock");',
            ),
            (
                "macro_shadow",
                'use std::include_str as include; pub const LOCK:&str=include!("../../../Cargo.lock");',
            ),
            ("group", "use std::{fs::read, r#include_bytes as data};"),
            ("bind", "use std::fs::read as include;"),
            ("qualified", '#[cfg(any())] crate::stuff::include!("x.inc");'),
        ]:
            with self.subTest(name=name):
                self.plant(
                    {
                        base + "lib.rs": code,
                        base + "x.inc": "pub fn f(){}",
                        base + "both.rs": "pub fn f(){}",
                    },
                    "include macro",
                )
        self.plant(
            {base + "lib.rs": 'pub const LOCK:&str=std::include_str!("../../../Cargo.lock");'}, None
        )

    def test_workspace_macro_edges(self):
        base = "crates/mf-air/src/"
        for name, source in [
            (
                "macro_attr_real",
                'macro_rules! platform { ($($meta:meta),*) => { $(#[$meta])* pub mod backend; }; } platform!(cfg_attr(unix,path="unix.rs"),cfg_attr(windows,path="win.rs")); pub const TEXT:&str=include_str!("unix.rs");',
            ),
            (
                "macro_attr",
                'macro_rules! backend { ($attr:meta) => { #[$attr] pub mod codec; }; } backend!(path="alt.rs"); pub const DATA:&str=include_str!("alt.rs");',
            ),
            (
                "macro_attr_lock",
                'macro_rules! backend { ($attr:meta) => { #[$attr] pub mod codec; }; } backend!(cfg_attr(unix,path="alt.rs"));',
            ),
            (
                "macro_alias",
                'macro_rules! bind { ($item:ident as $alias:ident) => { pub use std::$item as $alias; }; } bind!(include as load); load!("x.inc"); pub const DATA:&str=include_str!("x.inc");',
            ),
            ("extern", "macro_rules! m [ () => {{extern crate alloc;}} ];"),
            ("include", 'macro_rules! m ( () => {include!("x.inc")} );'),
            ("include_str", 'macro_rules! m { () => {r#include_str!("x.inc")} }'),
            ("include_bytes", 'macro_rules! m { () => {::core::include_bytes!("x.inc")} }'),
        ]:
            with self.subTest(name=name):
                self.plant(
                    {
                        base + "lib.rs": source,
                        base + "unix.rs": "pub fn f(){}",
                        base + "win.rs": "pub fn f(){}",
                        base
                        + "alt.rs": (
                            '#[cfg(any())] include!("../../../Cargo.lock");'
                            if name == "macro_attr_lock"
                            else "pub fn f(){}"
                        ),
                        base + "x.inc": "pub fn f(){}",
                    },
                    "macro_rules!",
                )
        self.plant(
            {
                base
                + "lib.rs": 'macro_rules! ok { ($m:meta) => {#[$m] pub struct S;}; } ok!(derive(Debug)); pub const LABEL:&str="mod use include";'
            },
            None,
        )

    def test_workspace_toolchain_globs(self):
        file = "crates/mf-air/src/lib.rs"
        for path in [
            "std::*",
            "::std::io::*",
            "core::prelude::v1::*",
            "::core::*",
            "std::{fmt::*,fs::read}",
            "{::core::fmt::*, std::fs::read}",
            "r#std::prelude::rust_2024::*",
        ]:
            with self.subTest(path=path):
                self.plant({file: f"pub use {path};"}, "glob")

    def test_conflict_precedes_nested_lock(self):
        base = "crates/mf-air/src/"
        source = '#[cfg(any())] include!("both.inc");'
        data = 'pub const X:&str=include_str!("both.inc");'
        for lock in ["", 'pub const L:&str=include_str!("../../../Cargo.lock");']:
            for first, last in [(source, data + lock), (data + lock, source)]:
                with self.subTest(first=first, lock=lock):
                    self.plant(
                        {
                            base + "lib.rs": "mod aaa; mod zzz;",
                            base + "aaa.rs": first,
                            base + "zzz.rs": last,
                            base + "both.inc": 'include!("../../../Cargo.lock");',
                        },
                        "file used as both Rust and data: " + str(self.root / base / "both.inc"),
                    )

    def test_unsafe_only_in_the_os_library(self):
        lib = "crates/mf-os/src/lib.rs"
        text = (self.root / lib).read_text()
        block = "pub fn f() -> u8 { let x = 1u8; let p = &raw const x;\n// SAFETY: p points to x.\nunsafe { *p } }\n"
        self.plant({lib: text + block}, None)
        self.plant(
            {lib: text + "/// # Safety\n/// p is valid.\npub unsafe fn f(p: *const u8) -> u8 { *p }"},
            "unsafe",
        )
        self.plant({"crates/mf-os/tests/a.rs": block}, "unsafe")
        self.plant({"crates/mf-os/examples/a.rs": block + "fn main(){f();}"}, "unsafe")
        # Another package cannot take the name of the library.
        self.plant(
            {
                "workers/common/Cargo.toml": (self.root / "workers/common/Cargo.toml").read_text()
                + '\n[lib]\nname="mf_os"\n',
                "workers/common/src/lib.rs": block,
            },
            "unsafe",
        )

    def test_reference_sees_only_inspection(self):
        lib = "workers/reference/src/lib.rs"
        self.plant({lib: "pub use mf_air::inspection::{Reader, decode};"}, None)
        for code in [
            "pub use mf_air::AirBuilder;",
            "pub use mf_air::{inspection, AirBuilder};",
            "pub use mf_air as air;",
            "pub use r#mf_air::Arena;",
            "pub use ::mf_air::*;",
            "extern crate mf_air as x; pub use x::Arena;",
            "#[cfg(any())] mod m { use mf_air::Arena; }",
        ]:
            with self.subTest(code=code):
                self.plant({lib: code}, "may name only mf_air::inspection")
        self.plant(
            {"workers/reference/tests/a.rs": "use mf_air::Arena;"},
            "may name only mf_air::inspection",
        )

    def test_frozen_data(self):
        code = 'pub const D:&str=include_str!("../../../schemas/inventory/v1.toml");'
        self.plant({"crates/mf-air/src/extra.inc": code, "crates/mf-client/src/lib.rs": code}, None)
        self.plant({"crates/mf-site/src/lib.rs": code}, "unreviewed source")
        self.plant(
            {
                "schemas/inventory/a.rs": "pub fn f(){}",
                "crates/mf-client/src/lib.rs": 'include!("../../../schemas/inventory/a.rs");',
            },
            "data folder",
        )
        self.plant(
            {
                "schemas/inventory/a.inc": "pub fn f(){}",
                "crates/mf-client/src/lib.rs": 'include!("../../../schemas/inventory/a.inc");',
            },
            "data folder",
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
