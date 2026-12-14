"""Data-free checks for the server release stage."""

import hashlib
import json
import tempfile
import tomllib
import unittest
import zipfile
from pathlib import Path, PureWindowsPath

import package_windows as release
import server_licenses


class WindowsPackageTests(unittest.TestCase):
    def test_build_paths_use_the_most_specific_prefix_last(self):
        home = PureWindowsPath(r"C:\Users\Build User")
        checkout = home / "src"
        with tempfile.TemporaryDirectory() as tmp:
            config = Path(tmp) / "target/release-paths.toml"
            release.write_remap_config(config, {checkout: "workspace", home: "profile"})
            flags = tomllib.loads(config.read_text(encoding="utf-8"))["target"][release.TARGET]["rustflags"]
            for root in (str(checkout), checkout.as_posix()):
                self.assertIn(f"--remap-path-prefix={root}=workspace", flags[-2:])
            self.assertEqual(len(flags), 4)

    def test_package_rejects_embedded_build_paths_before_writing(self):
        header = b"MZ" + bytes(58) + (64).to_bytes(4, "little") + b"PE\0\0\x64\x86"
        release.check_paths(header + b"workspace/d2-proto/src/lib.rs\0cargo/registry/src/lib.rs")
        paths = ("/home/builder/.cargo/registry", r"C:\Users\BUILD\src", "c:/USERS/build/src",
                 "/root/.cargo", "D:\\a\\_work\\1\\src", str(release.ROOT / "src" / "main.rs"))
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "dist"
            for path in paths:
                for encoding in ("utf-8", "utf-16le"):
                    with self.subTest(path=path, encoding=encoding), self.assertRaisesRegex(ValueError, "builder path"):
                        release.package(out, header + path.encode(encoding), {}, {}, 0)
            self.assertFalse(out.exists())

    def test_pins_are_consistent_and_immutable(self):
        manifest = tomllib.loads((release.ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        self.assertEqual(set(release.pins(manifest)), {"d2-proto", "casc-reader-rs"})
        dep = manifest["workspace"]["dependencies"]["d2-gs"]
        for invalid in ("main", "0" * 40):
            dep["rev"] = invalid
            with self.assertRaises(ValueError):
                release.pins(manifest)

    def test_licenses_reject_unknown_and_copyleft_terms(self):
        check = server_licenses._check_licence
        allowed = {"MIT", "Apache-2.0", "GPL-3.0-only"}
        self.assertTrue(check("a", "MIT OR Apache-2.0", allowed))
        self.assertFalse(check("a", "MIT AND Apache-2.0", allowed))
        for bad in ("", "MIT OR unknown", "MIT OR GPL-3.0-only", "(MIT"):
            with self.assertRaises(ValueError):
                check("a", bad, allowed)

    def test_zip_has_a_flat_stage_with_verified_digests(self):
        sources = {"d2-server": "a" * 40, "casc-reader-rs": "b" * 40, "d2-proto": "c" * 40}
        files = {"licenses/d2-server/" + name: name.encode() for name in
                 ("LICENSE.txt", "README.txt", "crates.txt", "crate-licences.txt")}
        header = b"MZ" + bytes(58) + (64).to_bytes(4, "little") + b"PE\0\0"
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            for wrong in (b"ELF", header + b"\x4c\x01", header + b"\x64\xaa"):
                with self.assertRaises(ValueError):
                    release.package(out, wrong, sources, files, 1)
            exe = header + b"\x64\x86"
            release.package(out, exe, sources, files, 1)
            artifact = out / release.ASSET
            digest = hashlib.sha256(artifact.read_bytes()).hexdigest()
            self.assertEqual((out / (release.ASSET + ".sha256")).read_bytes(),
                             f"{digest}  d2-server-windows-x64.zip\n".encode())
            with zipfile.ZipFile(artifact) as z:
                self.assertCountEqual(z.namelist(), [*files, "d2-server.exe", "REVISION", "server-stage.json"])
                meta = json.loads(z.read("server-stage.json"))
                self.assertEqual(meta["schema"], "d2-server-stage/1")
                self.assertEqual(meta["sources"], sources)
                self.assertEqual(meta["revision"], sources["d2-server"])
                self.assertEqual(z.read("REVISION").decode().split(), [meta["revision"], meta["built_utc"]])
                self.assertEqual(meta["exe"]["sha256"], hashlib.sha256(z.read("d2-server.exe")).hexdigest())
                self.assertEqual(meta["exe"]["bytes"], len(exe))
                self.assertEqual(meta["files"], {p: hashlib.sha256(z.read(p)).hexdigest() for p in files})


if __name__ == "__main__":
    unittest.main()
