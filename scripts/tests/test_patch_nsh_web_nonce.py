import os
import shutil
import subprocess
import sys
from pathlib import Path
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from patch_nsh_web_nonce import IMPORT_MAP, patch_package


class NshWebNonceTests(unittest.TestCase):
    def fixture(self, package):
        index = package / "index.html"
        index.write_bytes(
            b'<link rel="modulepreload" href="./nsh.1234567890.js">\n'
            b'<script type="application/json">{"runtime":"nsh.1234567890.js"}</script>\n'
            b'<script type="module" src="nsh-start.1111111111.js"></script>\n'
        )
        root = package / "nsh.1234567890.js"
        root.write_bytes(b'export * from "./browser.2222222222/runtime.js";')
        runtime = package / "browser.2222222222" / "runtime.js"
        runtime.parent.mkdir()
        runtime.write_bytes(IMPORT_MAP)
        for file in (index, root, runtime):
            for extension in (".br", ".gz"):
                file.with_name(file.name + extension).write_bytes(b"stale compressed body")
        return index, root, runtime

    @unittest.skipUnless(shutil.which("bash") and shutil.which("cargo"), "requires Bash and Cargo")
    def test_stage_core_from_clean_nsh_workspace(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            scripts = root / "scripts"
            scripts.mkdir()
            for name in ("nsh_web_package.sh", "patch_nsh_web_nonce.py"):
                shutil.copy(Path(__file__).resolve().parents[1] / name, scripts)
            i18n = root / "tools/i18n"
            i18n.mkdir(parents=True)
            (i18n / "generate.mjs").write_text('if (process.argv[2] !== "--check") process.exit(1)\n')
            (root / "Cargo.lock").write_text("version = 4\n")
            fixture = root / "fixture"
            fixture.mkdir()
            self.fixture(fixture)
            node = root / "node"
            node.write_text('''#!/usr/bin/env bash
set -eu
[[ "$*" == "tools/i18n/generate.mjs --check" ]]
touch i18n-checked
''')
            node.chmod(0o755)
            nsh = root / "nsh"
            nsh.write_text('''#!/usr/bin/env bash
set -eu
workspace=interfaces/panel/.nsh/rust-describe
case "$1" in
    check)
        test -f i18n-checked
        mkdir -p "$workspace/src"
        touch "$workspace/src/lib.rs"
        # Keep the clean fixture independent when TMPDIR is inside a Cargo workspace.
        printf '[workspace]\\n[package]\\nname = "panel-web"\\nversion = "0.1.0"\\n' > "$workspace/Cargo.toml" ;;
    --version) echo 'nsh 0.12.0' ;;
    package)
        grep -q 'name = "panel-web"' "$workspace/Cargo.lock"
        mkdir -p "$5"
        mv fixture "$5/Aleph Panel" ;;
    *) exit 2 ;;
esac
''')
            nsh.chmod(0o755)
            env = dict(os.environ, PATH=folder + os.pathsep + os.environ["PATH"], CARGO_NET_OFFLINE="true")
            subprocess.run(["bash", "scripts/nsh_web_package.sh", "--stage-core"], cwd=root, env=env, check=True)
            staged = root / "target/nsh-web-panel"
            self.assertIn(b"data-aleph-nsh-boot", (staged / "index.html").read_bytes())
            runtime, = staged.glob("browser.*/runtime.js")
            self.assertIn(b"?.nonce", runtime.read_bytes())

    def test_patch_readdresses_assets_and_removes_stale_bodies(self):
        with tempfile.TemporaryDirectory() as folder:
            package = Path(folder)
            index, old_root, old_runtime = self.fixture(package)
            patch_package(package)
            new_root, = package.glob("nsh.*.js")
            new_runtime, = package.glob("browser.*/runtime.js")
            self.assertNotEqual(old_root, new_root)
            self.assertNotEqual(old_runtime, new_runtime)
            self.assertEqual(index.read_bytes().count(new_root.name.encode()), 2)
            self.assertIn(b"data-aleph-nsh-boot", index.read_bytes())
            self.assertIn(new_runtime.parent.name.encode(), new_root.read_bytes())
            self.assertIn(b"?.nonce", new_runtime.read_bytes())
            self.assertEqual(list(package.rglob("*.br")) + list(package.rglob("*.gz")), [])

    def test_unknown_runtime_shape_leaves_package_intact(self):
        with tempfile.TemporaryDirectory() as folder:
            package = Path(folder)
            _, _, runtime = self.fixture(package)
            runtime.write_bytes(b"different upstream import map implementation")
            before = {file: file.read_bytes() for file in package.rglob("*") if file.is_file()}
            with self.assertRaisesRegex(ValueError, "unexpected NSH import map writer"):
                patch_package(package)
            after = {file: file.read_bytes() for file in package.rglob("*") if file.is_file()}
            self.assertEqual(before, after)


if __name__ == "__main__":
    unittest.main()
