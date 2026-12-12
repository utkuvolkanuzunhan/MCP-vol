#!/usr/bin/env python3
"""Repackage mcp-vol release binaries for npm and PyPI.

The GitHub release workflow already builds one native binary per target. This
script wraps those exact binaries (no rebuild) so JavaScript and Python users
can run `npx mcp-vol`, `uvx mcp-vol` or `pipx run mcp-vol` without a Rust
toolchain.

Standard library only, so it runs on any CI image with Python 3.8+.

Usage:
    python3 packaging/build_packages.py npm   --version 0.2.0 --artifacts DIR --out DIR
    python3 packaging/build_packages.py pypi  --version 0.2.0 --artifacts DIR --out DIR
    python3 packaging/build_packages.py check   # version consistency gate for CI

`--artifacts` is a directory holding the release archives
(`mcp-vol-v<version>-<target>.tar.gz` / `.zip`).
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import io
import json
import re
import shutil
import stat
import sys
import tarfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PACKAGING = Path(__file__).resolve().parent

NAME = "mcp-vol"
MCP_NAME = "io.github.utkuvolkanuzunhan/mcp-vol"
REPO_URL = "https://github.com/utkuvolkanuzunhan/MCP-vol"
DESCRIPTION = (
    "Zero-LLM deterministic linter and CI gate for MCP tool definitions: "
    "24 rules, source scan for Rust/TypeScript/Python/Go, RFC 6902 auto-fix, "
    "BM25 routing eval and a 7-tool stdio MCP server."
)
KEYWORDS = ["mcp", "model-context-protocol", "linter", "ai-agent", "llm", "cli", "bm25"]
LICENSE = "MIT OR Apache-2.0"

# One row per published platform. Linux uses static musl binaries, so a single
# build runs on every glibc and musl distribution (manylinux + musllinux tags).
TARGETS = [
    {
        "target": "x86_64-unknown-linux-musl",
        "npm_os": "linux",
        "npm_cpu": "x64",
        "wheel_tags": [
            "manylinux_2_17_x86_64",
            "manylinux2014_x86_64",
            "musllinux_1_1_x86_64",
        ],
        "exe": "mcp-vol",
        "archive": "tar.gz",
    },
    {
        "target": "aarch64-unknown-linux-musl",
        "npm_os": "linux",
        "npm_cpu": "arm64",
        "wheel_tags": [
            "manylinux_2_17_aarch64",
            "manylinux2014_aarch64",
            "musllinux_1_1_aarch64",
        ],
        "exe": "mcp-vol",
        "archive": "tar.gz",
    },
    {
        "target": "x86_64-apple-darwin",
        "npm_os": "darwin",
        "npm_cpu": "x64",
        "wheel_tags": ["macosx_10_12_x86_64"],
        "exe": "mcp-vol",
        "archive": "tar.gz",
    },
    {
        "target": "aarch64-apple-darwin",
        "npm_os": "darwin",
        "npm_cpu": "arm64",
        "wheel_tags": ["macosx_11_0_arm64"],
        "exe": "mcp-vol",
        "archive": "tar.gz",
    },
    {
        "target": "x86_64-pc-windows-msvc",
        "npm_os": "win32",
        "npm_cpu": "x64",
        "wheel_tags": ["win_amd64"],
        "exe": "mcp-vol.exe",
        "archive": "zip",
    },
]

# Fixed zip timestamp so the same binary always yields byte-identical wheels.
ZIP_DATE = (1980, 1, 1, 0, 0, 0)


# Platform packages live under the maintainer's npm scope: npm's spam filter rejected the
# unscoped `mcp-vol-win32-x64` name on the first 0.2.0 publish (E403), and scoped names
# are the usual pattern for per-platform binaries (`@esbuild/linux-x64`).
NPM_SCOPE = "@vthepro"


def npm_platform_dir(row: dict) -> str:
    """Directory name for a platform package inside the npm output folder."""
    return f"{NAME}-{row['npm_os']}-{row['npm_cpu']}"


def npm_platform_name(row: dict) -> str:
    return f"{NPM_SCOPE}/{npm_platform_dir(row)}"


def pep440(version: str) -> str:
    """Map a SemVer tag version to its PEP 440 spelling (0.2.0-rc.1 -> 0.2.0rc1)."""
    m = re.fullmatch(r"(\d+\.\d+\.\d+)(?:-(alpha|beta|rc)\.?(\d+))?", version)
    if not m:
        raise SystemExit(f"error: unsupported version {version!r} (want X.Y.Z or X.Y.Z-rc.N)")
    base, pre, num = m.groups()
    if not pre:
        return base
    return base + {"alpha": "a", "beta": "b", "rc": "rc"}[pre] + num


def archive_path(artifacts: Path, version: str, row: dict) -> Path:
    return artifacts / f"{NAME}-v{version}-{row['target']}.{row['archive']}"


def read_binary(archive: Path, exe: str) -> bytes:
    """Return the bytes of `exe` from a release .tar.gz or .zip archive."""
    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive) as zf:
            for info in zf.infolist():
                if Path(info.filename).name == exe:
                    return zf.read(info)
    else:
        with tarfile.open(archive, "r:gz") as tf:
            for member in tf.getmembers():
                if member.isfile() and Path(member.name).name == exe:
                    fh = tf.extractfile(member)
                    if fh is not None:
                        return fh.read()
    raise SystemExit(f"error: {exe} not found in {archive}")


def collect(artifacts: Path, version: str, allow_missing: bool) -> list[tuple[dict, bytes]]:
    found = []
    for row in TARGETS:
        path = archive_path(artifacts, version, row)
        if not path.is_file():
            if allow_missing:
                print(f"skip: {path.name} not found", file=sys.stderr)
                continue
            raise SystemExit(f"error: missing release archive {path}")
        found.append((row, read_binary(path, row["exe"])))
    if not found:
        raise SystemExit(f"error: no release archives for v{version} in {artifacts}")
    return found


# --------------------------------------------------------------------------- npm


def build_npm(version: str, artifacts: Path, out: Path, allow_missing: bool) -> list[Path]:
    """Write one directory per npm package; platform packages first, then `mcp-vol`."""
    binaries = collect(artifacts, version, allow_missing)
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    common = {
        "version": version,
        "license": LICENSE,
        "homepage": f"{REPO_URL}#readme",
        "repository": {"type": "git", "url": f"git+{REPO_URL}.git"},
        "bugs": {"url": f"{REPO_URL}/issues"},
    }
    written = []
    for row, data in binaries:
        name = npm_platform_name(row)
        pkg_dir = out / npm_platform_dir(row)
        (pkg_dir / "bin").mkdir(parents=True)
        exe_path = pkg_dir / "bin" / row["exe"]
        exe_path.write_bytes(data)
        exe_path.chmod(0o755)
        manifest = {
            "name": name,
            **common,
            "description": f"The {row['target']} binary for mcp-vol. Install `mcp-vol` instead.",
            "os": [row["npm_os"]],
            "cpu": [row["npm_cpu"]],
            "files": [f"bin/{row['exe']}"],
            "preferUnplugged": True,
        }
        (pkg_dir / "package.json").write_text(json.dumps(manifest, indent=2) + "\n")
        (pkg_dir / "README.md").write_text(
            f"# {name}\n\nPrebuilt `{row['target']}` binary for "
            f"[mcp-vol]({REPO_URL}). Do not install this directly: run `npx mcp-vol`.\n"
        )
        written.append(pkg_dir)

    main_dir = out / NAME
    (main_dir / "bin").mkdir(parents=True)
    shutil.copy2(PACKAGING / "npm" / "mcp-vol.js", main_dir / "bin" / "mcp-vol.js")
    (main_dir / "bin" / "mcp-vol.js").chmod(0o755)
    shutil.copy2(PACKAGING / "README.md", main_dir / "README.md")
    shutil.copy2(ROOT / "LICENSE-MIT", main_dir / "LICENSE-MIT")
    shutil.copy2(ROOT / "LICENSE-APACHE", main_dir / "LICENSE-APACHE")
    manifest = {
        "name": NAME,
        **common,
        "description": DESCRIPTION,
        "keywords": KEYWORDS,
        "mcpName": MCP_NAME,
        "bin": {NAME: "bin/mcp-vol.js"},
        "files": ["bin/mcp-vol.js", "LICENSE-MIT", "LICENSE-APACHE"],
        "engines": {"node": ">=14"},
        # Every platform package is listed, even one missing from this build,
        # so the main package never silently points at a stale version.
        "optionalDependencies": {npm_platform_name(row): version for row in TARGETS},
    }
    (main_dir / "package.json").write_text(json.dumps(manifest, indent=2) + "\n")
    written.append(main_dir)
    return written


# -------------------------------------------------------------------------- PyPI


def _record_hash(data: bytes) -> str:
    digest = hashlib.sha256(data).digest()
    return "sha256=" + base64.urlsafe_b64encode(digest).rstrip(b"=").decode()


def _metadata(version: str) -> str:
    readme = (PACKAGING / "README.md").read_text(encoding="utf-8")
    lines = [
        "Metadata-Version: 2.1",
        "Name: mcp-vol",
        f"Version: {version}",
        f"Summary: {DESCRIPTION}",
        f"Home-page: {REPO_URL}",
        "Author: Utku Volkan Uzunhan",
        f"License: {LICENSE}",
        f"Keywords: {','.join(KEYWORDS)}",
        f"Project-URL: Source, {REPO_URL}",
        f"Project-URL: Changelog, {REPO_URL}/blob/main/CHANGELOG.md",
        f"Project-URL: Issues, {REPO_URL}/issues",
        "Classifier: Development Status :: 4 - Beta",
        "Classifier: Environment :: Console",
        "Classifier: Intended Audience :: Developers",
        "Classifier: License :: OSI Approved :: MIT License",
        "Classifier: License :: OSI Approved :: Apache Software License",
        "Classifier: Programming Language :: Rust",
        "Classifier: Topic :: Software Development :: Quality Assurance",
        "Classifier: Topic :: Software Development :: Testing",
        "Requires-Python: >=3.8",
        "Description-Content-Type: text/markdown",
        "",
        readme,
    ]
    return "\n".join(lines)


def _zip_add(zf: zipfile.ZipFile, name: str, data: bytes, mode: int) -> None:
    info = zipfile.ZipInfo(name, date_time=ZIP_DATE)
    info.external_attr = (stat.S_IFREG | mode) << 16
    info.compress_type = zipfile.ZIP_DEFLATED
    zf.writestr(info, data)


def build_wheel(version: str, row: dict, binary: bytes, out: Path) -> Path:
    """Write a `py3-none-<platform>` wheel whose only payload is the native binary.

    The binary goes to `<dist>.data/scripts/`, which pip, uv and pipx install
    unchanged into the environment's `bin/` (or `Scripts\\`) directory.
    """
    pyver = pep440(version)
    dist = f"mcp_vol-{pyver}"
    platform = ".".join(row["wheel_tags"])
    filename = f"{dist}-py3-none-{platform}.whl"
    files: list[tuple[str, bytes, int]] = [
        (f"{dist}.data/scripts/{row['exe']}", binary, 0o755),
        (f"{dist}.dist-info/METADATA", _metadata(pyver).encode(), 0o644),
        (
            f"{dist}.dist-info/WHEEL",
            (
                "Wheel-Version: 1.0\nGenerator: mcp-vol packaging/build_packages.py\n"
                "Root-Is-Purelib: false\n"
                + "".join(f"Tag: py3-none-{tag}\n" for tag in row["wheel_tags"])
            ).encode(),
            0o644,
        ),
        (f"{dist}.dist-info/licenses/LICENSE-MIT", (ROOT / "LICENSE-MIT").read_bytes(), 0o644),
        (f"{dist}.dist-info/licenses/LICENSE-APACHE", (ROOT / "LICENSE-APACHE").read_bytes(), 0o644),
    ]
    record_name = f"{dist}.dist-info/RECORD"
    record = io.StringIO()
    for name, data, _ in files:
        record.write(f"{name},{_record_hash(data)},{len(data)}\n")
    record.write(f"{record_name},,\n")
    files.append((record_name, record.getvalue().encode(), 0o644))

    out.mkdir(parents=True, exist_ok=True)
    path = out / filename
    with zipfile.ZipFile(path, "w") as zf:
        for name, data, mode in files:
            _zip_add(zf, name, data, mode)
    return path


def build_pypi(version: str, artifacts: Path, out: Path, allow_missing: bool) -> list[Path]:
    return [build_wheel(version, row, data, out) for row, data in collect(artifacts, version, allow_missing)]


# ------------------------------------------------------------------------- check


def check(tag_version: str | None = None) -> list[str]:
    """Return version drift between the tag, Cargo.toml and server.json (empty = consistent)."""
    cargo = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    section = cargo.split("[workspace.package]", 1)[-1]
    m = re.search(r'^version\s*=\s*"([^"]+)"', section, re.M)
    if not m:
        return ["Cargo.toml: [workspace.package] version not found"]
    version = m.group(1)
    server = json.loads((ROOT / "server.json").read_text(encoding="utf-8"))
    problems = []
    if tag_version is not None and tag_version.lstrip("v") != version:
        problems.append(f"release tag v{tag_version.lstrip('v')} != Cargo.toml version {version!r}")
    if server.get("version") != version:
        problems.append(f"server.json version {server.get('version')!r} != Cargo.toml {version!r}")
    registries = set()
    for pkg in server.get("packages", []):
        registries.add(pkg.get("registryType"))
        want = pep440(version) if pkg.get("registryType") == "pypi" else version
        if pkg.get("version") != want:
            problems.append(
                f"server.json {pkg.get('registryType')}:{pkg.get('identifier')} "
                f"version {pkg.get('version')!r} != {want!r}"
            )
    for needed in ("cargo", "npm", "pypi"):
        if needed not in registries:
            problems.append(f"server.json has no {needed} package entry")
    if MCP_NAME != server.get("name"):
        problems.append(f"server.json name {server.get('name')!r} != {MCP_NAME!r}")
    if f"mcp-name: {MCP_NAME}" not in (PACKAGING / "README.md").read_text(encoding="utf-8"):
        problems.append("packaging/README.md lacks the `mcp-name:` line PyPI ownership checks need")
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="cmd", required=True)
    for cmd in ("npm", "pypi"):
        p = sub.add_parser(cmd)
        p.add_argument("--version", required=True, help="release version without the leading v")
        p.add_argument("--artifacts", required=True, type=Path)
        p.add_argument("--out", required=True, type=Path)
        p.add_argument("--allow-missing", action="store_true", help="skip targets without an archive")
    p = sub.add_parser("check")
    p.add_argument("--tag-version", help="also require this release tag version to match Cargo.toml")
    args = parser.parse_args(argv)

    if args.cmd == "check":
        problems = check(args.tag_version)
        for line in problems:
            print(f"error: {line}", file=sys.stderr)
        if not problems:
            print("packaging versions consistent")
        return 1 if problems else 0

    version = args.version.lstrip("v")
    build = build_npm if args.cmd == "npm" else build_pypi
    for path in build(version, args.artifacts, args.out, args.allow_missing):
        print(path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
