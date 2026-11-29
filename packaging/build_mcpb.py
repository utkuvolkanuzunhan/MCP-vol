#!/usr/bin/env python3
"""Build the mcp-vol MCP Bundle (.mcpb) from release archives.

An MCPB file is a zip with `manifest.json` at its root
(https://github.com/modelcontextprotocol/mcpb). Claude Desktop installs it with
one click, and Smithery lists local stdio servers only in this form.

One bundle carries every platform: `server/<os>-<cpu>/mcp-vol[.exe]`. MCPB has
no CPU field, so on macOS and Linux the manifest starts `server/run.sh`, which
picks the binary for `uname -m`; on Windows it starts the `.exe` directly.

Standard library only. Usage:

    python3 packaging/build_mcpb.py --version 0.2.0 --artifacts DIR --out dist/mcp-vol.mcpb

`--artifacts` holds the release archives (`mcp-vol-v<version>-<target>.tar.gz` / `.zip`).
"""

from __future__ import annotations

import argparse
import json
import re
import stat
import sys
import tarfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HERE = Path(__file__).resolve().parent / "mcpb"

NAME = "mcp-vol"
REPO_URL = "https://github.com/utkuvolkanuzunhan/MCP-vol"

# (release target, bundle directory, executable name, archive extension)
TARGETS = [
    ("x86_64-unknown-linux-musl", "linux-x64", "mcp-vol", "tar.gz"),
    ("aarch64-unknown-linux-musl", "linux-arm64", "mcp-vol", "tar.gz"),
    ("x86_64-apple-darwin", "darwin-x64", "mcp-vol", "tar.gz"),
    ("aarch64-apple-darwin", "darwin-arm64", "mcp-vol", "tar.gz"),
    ("x86_64-pc-windows-msvc", "win32-x64", "mcp-vol.exe", "zip"),
]

# Shown in Claude Desktop before install. Must match `mcp-vol mcp` (checked in tests).
TOOLS = [
    ("audit_mcp_tools", "Audit an MCP tool catalog with the 24 VOL001-VOL024 rules: scores, findings, fix hints and token cost."),
    ("compose_mcp_catalogs", "Audit several MCP servers together: per-server token share, cross-server duplicate names and deferral advice."),
    ("generate_repair_plan", "Worst-tool-first checklist of what to fix in a tool catalog."),
    ("suggest_tool_patches", "Deterministic RFC 6902 JSON Patch proposals for mechanical defects."),
    ("detect_tool_collisions", "Pairwise similarity of tools and shadowing risks inside one catalog."),
    ("benchmark_tool_routing", "Run a labelled query suite against a BM25, TF-IDF or hybrid ranker: Top-1, Recall@k, MRR, NDCG@k."),
    ("get_vol_rule_catalog", "Metadata for all 24 rules: code, slug, dimension, default severity."),
]

# Fixed timestamp so the same inputs give a byte-identical bundle.
ZIP_DATE = (1980, 1, 1, 0, 0, 0)


def manifest(version: str) -> dict:
    """Return manifest.json for `version` (MCPB manifest_version 0.3)."""
    mcp_args = ["mcp"]
    return {
        "manifest_version": "0.3",
        "name": NAME,
        "display_name": "mcp-vol",
        "version": version,
        "description": "Deterministic, zero-LLM linter for MCP tool definitions: 24 rules, multi-server collision and token checks, auto-fix patches.",
        "long_description": (
            "mcp-vol checks what a model actually sees in an MCP server (tool names, descriptions and "
            "JSON Schemas) with 24 deterministic rules (VOL001-VOL024). Each finding has a stable code, "
            "a JSON pointer to the field and a fix hint. All 7 tools are read-only, make no network "
            "calls and need no API key.\n\n"
            "Ask your agent to audit the tools of a server you are writing, or to check your whole "
            "client config for duplicate tool names and per-turn token cost.\n\n"
            f"CLI, GitHub Action and docs: {REPO_URL}"
        ),
        "author": {"name": "Utku Volkan Uzunhan", "url": "https://github.com/utkuvolkanuzunhan"},
        "repository": {"type": "git", "url": REPO_URL},
        "homepage": REPO_URL,
        "documentation": f"{REPO_URL}#readme",
        "support": f"{REPO_URL}/issues",
        "license": "MIT OR Apache-2.0",
        "keywords": ["mcp", "linter", "tool-definitions", "json-schema", "ai-agents", "developer-tools"],
        "server": {
            "type": "binary",
            "entry_point": "server/run.sh",
            "mcp_config": {
                "command": "/bin/sh",
                "args": ["${__dirname}/server/run.sh", *mcp_args],
                "env": {},
                "platform_overrides": {
                    "win32": {
                        "command": "${__dirname}/server/win32-x64/mcp-vol.exe",
                        "args": list(mcp_args),
                    }
                },
            },
        },
        "tools": [{"name": n, "description": d} for n, d in TOOLS],
        "tools_generated": False,
        "compatibility": {"platforms": ["darwin", "win32", "linux"]},
    }


def cargo_version() -> str:
    section = (ROOT / "Cargo.toml").read_text(encoding="utf-8").split("[workspace.package]", 1)[-1]
    m = re.search(r'^version\s*=\s*"([^"]+)"', section, re.M)
    if not m:
        raise SystemExit("error: [workspace.package] version not found in Cargo.toml")
    return m.group(1)


def read_binary(archive: Path, exe: str) -> bytes:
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


def _add(zf: zipfile.ZipFile, name: str, data: bytes, mode: int) -> None:
    info = zipfile.ZipInfo(name, date_time=ZIP_DATE)
    info.external_attr = (stat.S_IFREG | mode) << 16
    info.create_system = 3  # Unix, so unzip tools honour the mode bits
    info.compress_type = zipfile.ZIP_DEFLATED
    zf.writestr(info, data)


def build(version: str, artifacts: Path, out: Path, allow_missing: bool = False) -> Path:
    """Write the bundle to `out` and return its path."""
    files: list[tuple[str, bytes, int]] = []
    for target, folder, exe, ext in TARGETS:
        archive = artifacts / f"{NAME}-v{version}-{target}.{ext}"
        if not archive.is_file():
            if allow_missing:
                print(f"skip: {archive.name} not found", file=sys.stderr)
                continue
            raise SystemExit(f"error: missing release archive {archive}")
        files.append((f"server/{folder}/{exe}", read_binary(archive, exe), 0o755))
    if not files:
        raise SystemExit(f"error: no release archives for v{version} in {artifacts}")

    files.append(("server/run.sh", (HERE / "run.sh").read_bytes(), 0o755))
    files.append(("LICENSE-MIT", (ROOT / "LICENSE-MIT").read_bytes(), 0o644))
    files.append(("LICENSE-APACHE", (ROOT / "LICENSE-APACHE").read_bytes(), 0o644))
    body = json.dumps(manifest(version), indent=2, ensure_ascii=False) + "\n"
    files.insert(0, ("manifest.json", body.encode("utf-8"), 0o644))

    out.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(out, "w") as zf:
        for name, data, mode in files:
            _add(zf, name, data, mode)
    return out


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--version", required=True, help="release version without the leading v")
    parser.add_argument("--artifacts", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--allow-missing", action="store_true", help="skip targets without an archive")
    parser.add_argument("--manifest-only", action="store_true", help="print manifest.json and exit")
    args = parser.parse_args(argv)

    version = args.version.lstrip("v")
    if version != cargo_version():
        raise SystemExit(f"error: --version {version} != Cargo.toml {cargo_version()}")
    if args.manifest_only:
        print(json.dumps(manifest(version), indent=2))
        return 0
    print(build(version, args.artifacts, args.out, args.allow_missing))
    return 0


if __name__ == "__main__":
    sys.exit(main())
