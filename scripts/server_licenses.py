"""Licence files for d2-server.exe from locked, Windows-filtered Cargo metadata."""

import re
import tomllib
from pathlib import Path


REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
MIT = Path(__file__).resolve().parent / "licence-texts/MIT.txt"
LICENCE_NAME = re.compile(
    r"(?:licen[cs]e|copying|copyright|notice|unlicense)(?:[-_.].*)?"
    r"|.+[-_.](?:licen[cs]e|notice)(?:\.(?:txt|md))?", re.I
)

CRATES = """Rust crates of d2-server.exe: the crates reachable from package d2-server over normal dependency edges in
`cargo metadata --locked --filter-platform x86_64-pc-windows-msvc` of the d2-server workspace (Cargo unifies
features across the workspace, so the list can name a crate the program does not link; it misses none).
Columns: name version | licence (Cargo.toml; "clarified" = deny.toml [[licenses.clarify]]) | repository |
where the source of this build comes from. "own" crates are this project's code (LICENSE.txt and
README.txt); every other crate is used under its own licence (texts in crate-licences.txt and
standard-licences/). Procedural macros run at build time only.

"""

TEXTS = """Licence texts of the third-party Rust crates linked into d2-server.exe (crates.txt lists them). Each crate
is used under its own licence; for a crate under a choice of licences ("MIT OR Apache-2.0") every text it
ships is reproduced.

"""


def _text(path: Path) -> str:
    text = path.read_bytes().decode("utf-8").replace("\r\n", "\n")
    if not text.strip() or "\0" in text:
        raise ValueError(f"Empty or invalid licence text in {path}")
    return text


def _closure(meta: dict) -> list[dict]:
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = [i for i in meta["workspace_members"] if packages[i]["name"] == "d2-server"]
    if len(todo) != 1:
        raise ValueError("Expected one d2-server workspace package")
    seen = set()
    while todo:
        key = todo.pop()
        if key in seen:
            continue
        seen.add(key)
        for dep in nodes[key]["deps"]:
            if any(k.get("kind") is None for k in dep.get("dep_kinds") or [{}]):
                todo.append(dep["pkg"])
    return sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"], p["id"]))


def _source(pkg: dict, directory: Path, repos: dict) -> tuple[str, bool]:
    src = pkg.get("source")
    if src == REGISTRY:
        return "crates.io", False
    if isinstance(src, str) and src.startswith("git+https://github.com/5andr0/bnet-crypt-vm"):
        rev = src.rsplit("#", 1)[-1]
        return f"bnet-crypt-vm {rev}", True
    if src is None:
        for name, repo in repos.items():
            if directory.is_relative_to(repo):
                rel = directory.relative_to(repo)
                own = name != "casc-reader-rs" and (not rel.parts or rel.parts[0] == "crates")
                return f"{name} {rel.as_posix()}", own
    raise ValueError(f"Unexpected source for {pkg['name']} at {directory}")


def _check_licence(crate: str, expression: str, allowed: set[str]) -> bool:
    """Check all SPDX terms against policy and determine whether MIT alone covers the expression."""
    tokens = iter(re.findall(r"[^\s()]+|[()]", expression.replace("/", " OR ")))
    token = next(tokens, None)

    def parse(operator="OR"):
        nonlocal token
        values = []
        while True:
            if operator == "OR":
                values.append(parse("AND"))
            elif token == "(":
                token = next(tokens, None)
                values.append(parse())
                if token != ")":
                    raise ValueError(f"Invalid licence for {crate} ({expression})")
                token = next(tokens, None)
            else:
                term, token = token, next(tokens, None)
                if token == "WITH":
                    term = f"{term} WITH {next(tokens, None)}"
                    token = next(tokens, None)
                if term not in allowed or re.match(r"^(?:[AL]?GPL|MPL)\b", term):
                    raise ValueError(f"Disallowed third-party licence for {crate} ({expression})")
                values.append(term == "MIT")
            if token != operator:
                return any(values) if operator == "OR" else all(values)
            token = next(tokens, None)

    mit = parse()
    if token is not None:
        raise ValueError(f"Invalid licence for {crate} ({expression})")
    return mit


def _licences(directory: Path, declared: str | None) -> list[Path]:
    paths = {f for f in directory.iterdir() if f.is_file() and LICENCE_NAME.fullmatch(f.name)
             and f.suffix.lower() not in {".rs", ".toml", ".json", ".yml", ".yaml", ".sh", ".py", ".lock"}}
    folder = directory / "LICENSES"
    if folder.is_dir():
        paths.update(f for f in folder.iterdir() if f.is_file())
    if declared:
        paths.add((directory / declared).resolve())
    for path in paths:
        if not path.resolve().is_relative_to(directory) or not path.is_file():
            raise ValueError(f"Missing or out-of-package licence file {path}")
    if paths and not declared and all(re.search(r"(?:^|[-_.])(notice|copyright)\b", p.name, re.I) for p in paths):
        raise ValueError(f"Only notices found, missing licence text in {directory}")
    return sorted(paths, key=lambda f: (f.parent.as_posix(), f.name.lower(), f.name))


def collect(root: Path, meta: dict, sources: dict) -> tuple[dict[str, bytes], int]:
    """Return archive entries and the number of crates reachable over normal dependency edges."""
    repos = {"d2-server": root.resolve(), "d2-proto": (root.parent / "d2-proto").resolve(),
             "casc-reader-rs": (root.parent / "casc-reader-rs").resolve()}
    policy_path = root / "deny.toml"
    policy = tomllib.loads(_text(policy_path)).get("licenses", {}) if policy_path.exists() else {}
    allowed = set(policy.get("allow", ["MIT", "Apache-2.0"]))
    exceptions = {e["crate"]: set(e["allow"]) for e in policy.get("exceptions", [])}
    clarify = {c["crate"]: c["expression"] for c in policy.get("clarify", [])}
    packages = _closure(meta)
    project = next(p["license"] for p in packages if p["name"] == "d2-server" and p["id"] in meta["workspace_members"])
    if project != "AGPL-3.0-or-later":
        raise ValueError(f"Review d2-server's licence before packaging {project}")

    files = {"LICENSE.txt": _text(root / "LICENSE")}
    revisions = []
    for name, repo in repos.items():
        if not re.fullmatch(r"[0-9a-f]{40}", sources[name]):
            raise ValueError(f"Expected a full revision for {name}")
        files[f"notices/{name}/NOTICE.md"] = _text(repo / "NOTICE.md")
        revisions.append(f"  {name} {sources[name]}  (https://github.com/5andr0/{name})")
    rows, blocks = [], []
    for pkg in packages:
        name, version = pkg["name"], pkg["version"]
        crate = f"{name} {version}"
        directory = Path(pkg["manifest_path"]).resolve().parent
        source, own = _source(pkg, directory, repos)
        licence = clarify.get(name, pkg.get("license") or "").strip()
        repository = pkg.get("repository") or "-"
        notes = ["own"] if own else []
        if any("proc-macro" in t["kind"] for t in pkg.get("targets", [])):
            notes.append("proc-macro")
        if name in clarify:
            notes.append("clarified")
        rows.append(f"{crate} | {licence} | {repository} | {source}" + (f" | {', '.join(notes)}" if notes else ""))
        if own:
            if name == "bnet-crypt-vm" and not licence:
                continue
            if licence != project:
                raise ValueError(f"Project licence does not cover {crate} ({licence})")
            continue

        mit = _check_licence(crate, licence, allowed | exceptions.get(name, set()))
        paths = _licences(directory, pkg.get("license_file"))
        for path in paths:
            shown = path.relative_to(directory).as_posix()
            blocks.append(f"===== {crate} : {shown} =====\n{_text(path).rstrip()}\n")
        if paths:
            continue
        if not mit:
            raise ValueError(f"No licence file or standard text for {crate} ({licence})")
        files["standard-licences/MIT.txt"] = _text(MIT)
        blocks.append(f"===== {crate} : standard licence text, the crate ships no licence file =====\n"
                      f"Declared licence (Cargo.toml): {licence}\n"
                      "Standard text: standard-licences/MIT.txt\n"
                      f"Authors (Cargo.toml): {', '.join(pkg.get('authors') or []) or '-'}\n"
                      f"Repository: {repository}\n")

    files["crates.txt"] = CRATES + "\n".join(rows) + "\n"
    files["crate-licences.txt"] = TEXTS + "\n".join(blocks)
    files["README.txt"] = (
        "d2-server.exe\n\n"
        f"This Diablo II 1.14d game server is licensed under {project} (LICENSE.txt).\n"
        "The Windows build uses these source revisions.\n" + "\n".join(revisions) + "\n\n"
        "See crates.txt for Rust dependencies and crate-licences.txt for their licence texts.\n"
        "The notices for source code used by each repository are in notices/<repository>/.\n\n"
        "This package includes no game data. The server reads files from your licensed installation\n"
        "of Diablo II 1.14d or Diablo II: Resurrected. Diablo and Blizzard Entertainment are trademarks\n"
        "of Blizzard Entertainment, Inc. This project is not affiliated with or endorsed by Blizzard Entertainment.\n"
    )
    return {f"licenses/d2-server/{k}": v.encode("utf-8") for k, v in files.items()}, len(packages)
