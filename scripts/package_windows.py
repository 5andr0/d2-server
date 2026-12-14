"""Build the verified d2-server-stage/1 release archive from a Windows MSVC build."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import tomllib
import zipfile
from datetime import datetime, timezone
from pathlib import Path

from server_licenses import collect

ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc"
EXE = "d2-server.exe"
ASSET = "d2-server-windows-x64.zip"
PINS = ("d2-proto", "casc-reader-rs")


def pins(manifest):
    deps = manifest["workspace"]["dependencies"]
    result = {}
    for repo in PINS:
        url = f"https://github.com/5andr0/{repo}"
        revisions = {dep.get("rev", "") for dep in deps.values()
                     if isinstance(dep, dict) and dep.get("git", "").removesuffix(".git") == url}
        if len(revisions) != 1 or not re.fullmatch("[0-9a-f]{40}", next(iter(revisions))):
            raise ValueError(f"Expected one full revision for {repo}")
        result[repo] = revisions.pop()
    return result


def verify_checkout(root, expected):
    def git(*args):
        return subprocess.check_output(["git", "-C", root, *args], text=True).strip()

    if git("rev-parse", "HEAD") != expected or git("status", "--porcelain", "--untracked-files=no"):
        raise ValueError(f"Expected clean tracked files at {expected} in {root}")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def build_roots():
    home = Path.home()
    roots = {
        home: "profile",
        Path(os.getenv("CARGO_HOME", home / ".cargo")): "cargo",
        ROOT.parent: "workspace",
        Path(os.getenv("CARGO_TARGET_DIR", ROOT / "target")): "target",
    }
    for var, name in (("RUSTUP_HOME", "rustup"), ("RUNNER_TEMP", "temp"), ("XWIN_CACHE_DIR", "xwin")):
        if os.getenv(var):
            roots[Path(os.environ[var])] = name
    resolved = {path.resolve(): name for path, name in roots.items()}
    return {path: name for path, name in resolved.items() if path.parent != path}


def remap_flags(roots):
    # rustc takes the last matching prefix. Keep dependency names in diagnostics
    # even when the checkout and registry both live under the builder's profile.
    flags = []
    for root, name in sorted(roots.items(), key=lambda pair: len(str(pair[0]))):
        for prefix in sorted({str(root), root.as_posix()}):
            flags.append(f"--remap-path-prefix={prefix}={name}")
    return flags


def write_remap_config(path, roots):
    flags = remap_flags(roots)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"target.{TARGET}.rustflags = {json.dumps(flags, ensure_ascii=False)}\n", encoding="utf-8")


def check_paths(exe):
    # Linkers and build scripts can emit paths independently of rustc.
    data = exe.lower().replace(b"\\", b"/")
    prefixes = ["/home/", "/users/", "/root/", "/_work/"]
    prefixes.extend(root.as_posix() + "/" for root in build_roots())
    for prefix in prefixes:
        for encoding in ("utf-8", "utf-16le"):
            if prefix.encode(encoding).lower() in data:
                raise ValueError("Windows executable contains an absolute builder path")


def package(output, exe, sources, licenses, count):
    # Reject an accidental host build before creating a release asset.
    pe = int.from_bytes(exe[60:64], "little")
    if not exe.startswith(b"MZ") or pe < 64 or exe[pe:pe + 6] != b"PE\0\0\x64\x86":
        raise ValueError("Expected an AMD64 Windows executable")
    check_paths(exe)
    rev = sources["d2-server"]
    utc = datetime.now(timezone.utc).isoformat(timespec="seconds")
    manifest = {
        "schema": "d2-server-stage/1", "revision": rev, "built_utc": utc, "sources": sources,
        "exe": {"name": EXE, "bytes": len(exe), "sha256": sha(exe), "release_copy": EXE},
        "crates": count, "files": {name: sha(data) for name, data in licenses.items()},
    }
    output.mkdir(parents=True, exist_ok=True)
    artifact = output / ASSET
    with zipfile.ZipFile(artifact, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr(EXE, exe)
        archive.writestr("REVISION", f"{rev} {utc}\n")
        archive.writestr("server-stage.json", json.dumps(manifest, sort_keys=True, indent=2) + "\n")
        for name, data in sorted(licenses.items()):
            archive.writestr(name, data)
    digest = f"{sha(artifact.read_bytes())}  {ASSET}\n"
    (output / (ASSET + ".sha256")).write_bytes(digest.encode("ascii"))
    print(digest, end="")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pins", action="store_true", help="print checkout revisions for GitHub Actions")
    parser.add_argument("--remap-config", type=Path, help="write the local Cargo path mappings for a release build")
    parser.add_argument("--remap-flags", action="store_true", help="print Cargo RUSTFLAGS path mappings for a release build")
    parser.add_argument("--revision")
    parser.add_argument("--output", type=Path, default=ROOT / "target/dist")
    args = parser.parse_args()
    if args.remap_config:
        write_remap_config(args.remap_config, build_roots())
        return
    if args.remap_flags:
        print(" ".join(remap_flags(build_roots())))
        return
    deps = pins(tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8")))
    if args.pins:
        for repo, rev in deps.items():
            print(f"{repo.replace('-', '_')}={rev}")
        return
    if not args.revision or not re.fullmatch("[0-9a-f]{40}", args.revision):
        parser.error("--revision requires the full server commit")
    sources = {"d2-server": args.revision, **deps}
    verify_checkout(ROOT, args.revision)
    for name, rev in deps.items():
        verify_checkout(ROOT.parent / name, rev)
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET], cwd=ROOT))
    licenses, count = collect(ROOT, meta, sources)
    exe = Path(meta["target_directory"]) / TARGET / "release" / EXE
    package(args.output, exe.read_bytes(), sources, licenses, count)


if __name__ == "__main__":
    main()
