"""Tests for packaging/build_packages.py (run: python3 -m unittest discover -s packaging)."""

from __future__ import annotations

import base64
import hashlib
import io
import json
import os
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_packages as bp  # noqa: E402

VERSION = "9.8.7"


def fake_archives(directory: Path, version: str = VERSION) -> dict[str, bytes]:
    """Write one release-shaped archive per target; return target -> binary bytes."""
    payloads = {}
    for row in bp.TARGETS:
        data = f"binary for {row['target']}".encode()
        payloads[row["target"]] = data
        path = bp.archive_path(directory, version, row)
        if row["archive"] == "zip":
            with zipfile.ZipFile(path, "w") as zf:
                zf.writestr(row["exe"], data)
                zf.writestr("README.md", b"readme")
        else:
            with tarfile.open(path, "w:gz") as tf:
                for name, blob in ((f"./{row['exe']}", data), ("./README.md", b"readme")):
                    info = tarfile.TarInfo(name)
                    info.size = len(blob)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(blob))
    return payloads


class Pep440Test(unittest.TestCase):
    def test_release_and_prerelease(self):
        self.assertEqual(bp.pep440("0.2.0"), "0.2.0")
        self.assertEqual(bp.pep440("0.2.0-rc.1"), "0.2.0rc1")
        self.assertEqual(bp.pep440("1.0.0-beta.3"), "1.0.0b3")
        self.assertEqual(bp.pep440("1.0.0-alpha.2"), "1.0.0a2")

    def test_rejects_unknown(self):
        with self.assertRaises(SystemExit):
            bp.pep440("1.0")


class NpmTest(unittest.TestCase):
    def test_builds_platform_and_main_packages(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            payloads = fake_archives(tmp)
            dirs = bp.build_npm(VERSION, tmp, tmp / "out", allow_missing=False)
            # Platform packages come first so they are published before `mcp-vol`.
            self.assertEqual(dirs[-1].name, "mcp-vol")
            self.assertEqual(len(dirs), len(bp.TARGETS) + 1)

            for row in bp.TARGETS:
                pkg = tmp / "out" / bp.npm_platform_dir(row)
                manifest = json.loads((pkg / "package.json").read_text())
                self.assertEqual(manifest["name"], bp.npm_platform_name(row))
                self.assertTrue(manifest["name"].startswith(bp.NPM_SCOPE + "/"))
                self.assertEqual(manifest["version"], VERSION)
                self.assertEqual(manifest["os"], [row["npm_os"]])
                self.assertEqual(manifest["cpu"], [row["npm_cpu"]])
                exe = pkg / "bin" / row["exe"]
                self.assertEqual(exe.read_bytes(), payloads[row["target"]])
                self.assertTrue(exe.stat().st_mode & stat.S_IXUSR)

            main = json.loads((tmp / "out" / "mcp-vol" / "package.json").read_text())
            self.assertEqual(main["bin"], {"mcp-vol": "bin/mcp-vol.js"})
            self.assertEqual(main["mcpName"], bp.MCP_NAME)
            self.assertEqual(
                main["optionalDependencies"],
                {bp.npm_platform_name(row): VERSION for row in bp.TARGETS},
            )
            self.assertTrue((tmp / "out" / "mcp-vol" / "bin" / "mcp-vol.js").is_file())

    def test_launcher_resolves_package_names_built_here(self):
        launcher = (bp.PACKAGING / "npm" / "mcp-vol.js").read_text()
        self.assertIn(f"`{bp.NPM_SCOPE}/mcp-vol-${{process.platform}}-${{process.arch}}`", launcher)
        node_names = {(r["npm_os"], r["npm_cpu"]) for r in bp.TARGETS}
        self.assertLessEqual(node_names, {(o, c) for o in ("linux", "darwin", "win32") for c in ("x64", "arm64")})

    def test_missing_archive_fails_unless_allowed(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fake_archives(tmp)
            bp.archive_path(tmp, VERSION, bp.TARGETS[0]).unlink()
            with self.assertRaises(SystemExit):
                bp.build_npm(VERSION, tmp, tmp / "out", allow_missing=False)
            dirs = bp.build_npm(VERSION, tmp, tmp / "out", allow_missing=True)
            self.assertEqual(len(dirs), len(bp.TARGETS))


class WheelTest(unittest.TestCase):
    def test_wheels_are_valid_and_reproducible(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            payloads = fake_archives(tmp)
            wheels = bp.build_pypi(VERSION, tmp, tmp / "out", allow_missing=False)
            self.assertEqual(len(wheels), len(bp.TARGETS))
            first = [w.read_bytes() for w in wheels]
            again = bp.build_pypi(VERSION, tmp, tmp / "out", allow_missing=False)
            self.assertEqual(first, [w.read_bytes() for w in again])

            for row, wheel in zip(bp.TARGETS, wheels):
                self.assertEqual(
                    wheel.name, f"mcp_vol-{VERSION}-py3-none-{'.'.join(row['wheel_tags'])}.whl"
                )
                with zipfile.ZipFile(wheel) as zf:
                    script = f"mcp_vol-{VERSION}.data/scripts/{row['exe']}"
                    self.assertEqual(zf.read(script), payloads[row["target"]])
                    mode = zf.getinfo(script).external_attr >> 16
                    self.assertTrue(mode & stat.S_IXUSR)

                    wheel_meta = zf.read(f"mcp_vol-{VERSION}.dist-info/WHEEL").decode()
                    self.assertIn("Root-Is-Purelib: false", wheel_meta)
                    for tag in row["wheel_tags"]:
                        self.assertIn(f"Tag: py3-none-{tag}", wheel_meta)

                    metadata = zf.read(f"mcp_vol-{VERSION}.dist-info/METADATA").decode()
                    self.assertIn("Name: mcp-vol\n", metadata)
                    self.assertIn(f"Version: {VERSION}\n", metadata)
                    self.assertIn(f"mcp-name: {bp.MCP_NAME}", metadata)

                    record = zf.read(f"mcp_vol-{VERSION}.dist-info/RECORD").decode().splitlines()
                    listed = {line.split(",")[0] for line in record}
                    self.assertEqual(listed, set(zf.namelist()))
                    for line in record:
                        name, digest, size = line.rsplit(",", 2)
                        if name.endswith("RECORD"):
                            self.assertEqual((digest, size), ("", ""))
                            continue
                        data = zf.read(name)
                        want = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=")
                        self.assertEqual(digest, "sha256=" + want.decode())
                        self.assertEqual(int(size), len(data))

    def test_prerelease_uses_pep440_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fake_archives(tmp, "1.0.0-rc.2")
            wheels = bp.build_pypi("1.0.0-rc.2", tmp, tmp / "out", allow_missing=False)
            self.assertTrue(all(w.name.startswith("mcp_vol-1.0.0rc2-") for w in wheels))


class CheckTest(unittest.TestCase):
    def test_repository_versions_are_consistent(self):
        self.assertEqual(bp.check(), [])

    def test_tag_mismatch_is_reported(self):
        self.assertTrue(any("release tag" in p for p in bp.check("v999.0.0")))


def _extract_action_run_blocks() -> tuple[str, str]:
    lines = (bp.ROOT / "action.yml").read_text(encoding="utf-8").splitlines()
    blocks: list[str] = []
    i = 0
    while i < len(lines):
        if lines[i] == "      run: |":
            i += 1
            buf: list[str] = []
            while i < len(lines):
                line = lines[i]
                if line == "":
                    buf.append("")
                elif line.startswith("        "):
                    buf.append(line[8:])
                else:
                    break
                i += 1
            blocks.append("\n".join(buf) + "\n")
        else:
            i += 1
    assert len(blocks) == 2, f"expected 2 run blocks in action.yml, found {len(blocks)}"
    return blocks[0], blocks[1]


def _parse_toml_section(text: str, header: str) -> dict[str, str]:
    in_section = False
    out: dict[str, str] = {}
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("[") and line.endswith("]"):
            in_section = line == header
            continue
        if in_section and "=" in line:
            k, v = line.split("=", 1)
            out[k.strip()] = v.strip().strip('"')
    return out


def _parse_precommit_hooks(text: str) -> dict[str, dict[str, object]]:
    lines = text.splitlines()
    hooks: dict[str, dict[str, object]] = {}
    i = 0
    while i < len(lines):
        if lines[i].startswith("- id:"):
            hook_id = lines[i].split(":", 1)[1].strip()
            entry: dict[str, object] = {}
            i += 1
            while i < len(lines) and not lines[i].startswith("- id:"):
                line = lines[i]
                if line.startswith("  entry:"):
                    val = line.split(":", 1)[1].strip()
                    if val in (">-", ">"):
                        folded: list[str] = []
                        i += 1
                        while i < len(lines) and (lines[i].startswith("    ") or lines[i] == ""):
                            if lines[i].strip():
                                folded.append(lines[i].strip())
                            i += 1
                        entry["entry"] = " ".join(folded)
                        continue
                    entry["entry"] = val
                elif line.startswith("  args:"):
                    entry["args"] = json.loads(line.split(":", 1)[1].strip())
                elif line.startswith("  pass_filenames:"):
                    entry["pass_filenames"] = line.split(":", 1)[1].strip()
                i += 1
            hooks[hook_id] = entry
        else:
            i += 1
    return hooks


class ActionYmlTest(unittest.TestCase):
    def test_f19_version_strips_leading_v(self):
        install_script, _ = _extract_action_run_blocks()
        self.assertIn('VERSION="${MCP_VOL_VERSION#v}"', install_script)
        self.assertNotIn('VERSION="$MCP_VOL_VERSION"', install_script)
        self.assertIn('TAG="v$VERSION"', install_script)

        if os.name == "posix" and shutil.which("bash"):
            start = install_script.index("# Pin order:")
            end = install_script.index("verify_sha256()")
            snippet = install_script[start:end] + '\nprintf "%s|%s\\n" "$VERSION" "$TAG"\n'
            for env_extra, want in [
                ({"MCP_VOL_VERSION": "v0.2.0", "MCP_VOL_ACTION_REF": ""}, "0.2.0|v0.2.0"),
                ({"MCP_VOL_VERSION": "0.2.0", "MCP_VOL_ACTION_REF": ""}, "0.2.0|v0.2.0"),
                ({"MCP_VOL_VERSION": "", "MCP_VOL_ACTION_REF": "v0.2.0"}, "0.2.0|v0.2.0"),
            ]:
                env = {**os.environ, **env_extra}
                res = subprocess.run(
                    ["bash", "-c", snippet],
                    env=env,
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    check=False,
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(res.stdout.strip(), want)

    def test_f19_cargo_fallback_enables_https_feature(self):
        install_script, _ = _extract_action_run_blocks()
        lines = [
            line.strip()
            for line in install_script.splitlines()
            if line.strip().startswith("cargo install mcp-vol-cli")
        ]
        self.assertGreaterEqual(len(lines), 2)
        for line in lines:
            self.assertIn("--features https", line)
            self.assertIn("--locked", line)

    def test_f19_and_o5_pr_comment_jq_filter(self):
        _, audit_script = _extract_action_run_blocks()
        m = re.search(r"jq -r --arg m \"\$marker\" '([^']+)'", audit_script)
        self.assertIsNotNone(m, "PR comment jq filter not found in action.yml")
        jq_filter = m.group(1)
        self.assertIn('(.body // "")', jq_filter)
        self.assertIn('.user.type == "Bot"', jq_filter)
        self.assertIn("startswith($m)", jq_filter)

        if shutil.which("jq"):
            marker = "<!-- mcp-vol-pr-comment -->"
            cases = [
                # F19: null body before bot comment must not crash jq.
                (
                    [
                        {"id": 1, "user": {"type": "Bot"}, "body": None},
                        {"id": 2, "user": {"type": "Bot"}, "body": f"{marker}\nhi"},
                    ],
                    "2",
                ),
                # O5: human comment with marker must be skipped in favor of bot comment.
                (
                    [
                        {"id": 10, "user": {"type": "User", "login": "alice"}, "body": f"{marker}\nspoof"},
                        {"id": 20, "user": {"type": "Bot", "login": "github-actions[bot]"}, "body": f"{marker}\nreal"},
                    ],
                    "20",
                ),
                # O5: human-only marker yields empty so action creates its own comment.
                (
                    [{"id": 10, "user": {"type": "User"}, "body": f"{marker}\nspoof"}],
                    "",
                ),
                # Guard: null user or unrelated bot comment yields empty without error.
                (
                    [
                        {"id": 30, "user": None, "body": f"{marker}\nghost"},
                        {"id": 31, "user": {"type": "Bot"}, "body": "other bot"},
                    ],
                    "",
                ),
            ]
            for payload, want in cases:
                res = subprocess.run(
                    ["jq", "-r", "--arg", "m", marker, jq_filter],
                    input=json.dumps(payload),
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    check=False,
                )
                self.assertEqual(res.returncode, 0, f"jq failed on {payload}: {res.stderr}")
                self.assertEqual(res.stdout.strip(), want, f"wrong id for {payload}")

    def test_f19_mutually_exclusive_source_inputs(self):
        _, audit_script = _extract_action_run_blocks()
        self.assertIn("Provide only one of", audit_script)

        if os.name == "posix" and shutil.which("bash"):
            with tempfile.TemporaryDirectory() as tmp:
                tmp_path = Path(tmp)
                log_file = tmp_path / "args.log"
                mock_bin = tmp_path / "mcp-vol"
                mock_bin.write_text(
                    '#!/bin/sh\nprintf "%s\\n" "$@" > "$MOCK_LOG"\necho "ok"\n',
                    encoding="utf-8",
                )
                mock_bin.chmod(0o755)
                base_env = {
                    **os.environ,
                    "PATH": f"{tmp_path}:{os.environ.get('PATH', '')}",
                    "MOCK_LOG": str(log_file),
                    "INPUT_SCAN": "",
                    "INPUT_FILE": "",
                    "INPUT_STDIO": "",
                    "INPUT_HTTP": "",
                    "INPUT_FORMAT": "markdown",
                    "INPUT_FAIL_ON": "error",
                    "INPUT_TIMEOUT_SECS": "15",
                    "INPUT_SARIF_OUTPUT": "",
                    "INPUT_ALLOW_EMPTY": "false",
                    "MCP_VOL_COMMENT": "false",
                    "GITHUB_STEP_SUMMARY": "",
                }
                for conflict in [
                    {"INPUT_SCAN": "./src", "INPUT_FILE": "tools.json"},
                    {"INPUT_STDIO": "srv", "INPUT_HTTP": "http://127.0.0.1:8080/mcp"},
                ]:
                    if log_file.exists():
                        log_file.unlink()
                    res = subprocess.run(
                        ["bash", "-c", audit_script],
                        env={**base_env, **conflict},
                        capture_output=True,
                        text=True,
                        encoding="utf-8",
                        check=False,
                    )
                    self.assertEqual(res.returncode, 2, f"expected exit 2 for {conflict}: {res.stdout}{res.stderr}")
                    self.assertFalse(log_file.exists(), "mcp-vol must not run when multiple sources are set")

                # Guard: single source still executes normally.
                res = subprocess.run(
                    ["bash", "-c", audit_script],
                    env={**base_env, "INPUT_FILE": "tools.json"},
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    check=False,
                )
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertEqual(
                    log_file.read_text(encoding="utf-8").splitlines(),
                    ["check", "--timeout-secs", "15", "tools.json", "--format", "markdown", "--fail-on", "error"],
                )

    def test_d4_allow_empty_input_and_forwarding(self):
        action_text = (bp.ROOT / "action.yml").read_text(encoding="utf-8")
        self.assertIn("\n  allow-empty:\n", action_text)
        self.assertIn("INPUT_ALLOW_EMPTY: ${{ inputs.allow-empty }}", action_text)
        _, audit_script = _extract_action_run_blocks()
        self.assertIn("SRC_ARGS+=(--allow-empty)", audit_script)

        if os.name == "posix" and shutil.which("bash"):
            with tempfile.TemporaryDirectory() as tmp:
                tmp_path = Path(tmp)
                log_file = tmp_path / "args.log"
                mock_bin = tmp_path / "mcp-vol"
                mock_bin.write_text(
                    '#!/bin/sh\nprintf "%s\\n" "$@" > "$MOCK_LOG"\necho "ok"\n',
                    encoding="utf-8",
                )
                mock_bin.chmod(0o755)
                base_env = {
                    **os.environ,
                    "PATH": f"{tmp_path}:{os.environ.get('PATH', '')}",
                    "MOCK_LOG": str(log_file),
                    "INPUT_SCAN": "",
                    "INPUT_FILE": "",
                    "INPUT_STDIO": "",
                    "INPUT_HTTP": "",
                    "INPUT_FORMAT": "markdown",
                    "INPUT_FAIL_ON": "error",
                    "INPUT_TIMEOUT_SECS": "15",
                    "INPUT_SARIF_OUTPUT": "",
                    "MCP_VOL_COMMENT": "false",
                    "GITHUB_STEP_SUMMARY": "",
                }
                for extra, want_flag in [
                    ({"INPUT_FILE": "empty.json", "INPUT_ALLOW_EMPTY": "true"}, True),
                    ({"INPUT_SCAN": "./src", "INPUT_ALLOW_EMPTY": "true"}, True),
                    ({"INPUT_FILE": "empty.json", "INPUT_ALLOW_EMPTY": "false"}, False),
                ]:
                    res = subprocess.run(
                        ["bash", "-c", audit_script],
                        env={**base_env, **extra},
                        capture_output=True,
                        text=True,
                        encoding="utf-8",
                        check=False,
                    )
                    self.assertEqual(res.returncode, 0, res.stderr)
                    called = log_file.read_text(encoding="utf-8").splitlines()
                    if want_flag:
                        self.assertIn("--allow-empty", called, f"missing --allow-empty for {extra}")
                    else:
                        self.assertNotIn("--allow-empty", called, f"unexpected --allow-empty for {extra}")


class BinstallMetadataTest(unittest.TestCase):
    def test_f20_binstall_urls_match_release_archives(self):
        cli_toml = (bp.ROOT / "crates" / "mcp-vol-cli" / "Cargo.toml").read_text(encoding="utf-8")
        unix = _parse_toml_section(cli_toml, "[package.metadata.binstall]")
        win = _parse_toml_section(cli_toml, "[package.metadata.binstall.overrides.x86_64-pc-windows-msvc]")

        self.assertEqual(unix.get("pkg-fmt"), "tgz")
        self.assertEqual(win.get("pkg-fmt"), "zip")
        self.assertNotIn("{ archive-format }", unix.get("pkg-url", ""))
        self.assertIn("pkg-url", win)

        for row in bp.TARGETS:
            tmpl = win["pkg-url"] if row["target"] == "x86_64-pc-windows-msvc" else unix["pkg-url"]
            url = (
                tmpl.replace("{ repo }", bp.REPO_URL)
                .replace("{ version }", VERSION)
                .replace("{ target }", row["target"])
            )
            want_name = bp.archive_path(Path("."), VERSION, row).name
            self.assertEqual(url, f"{bp.REPO_URL}/releases/download/v{VERSION}/{want_name}")


class PreCommitHooksTest(unittest.TestCase):
    def test_f24_check_hook_audits_multiple_files(self):
        hooks = _parse_precommit_hooks((bp.ROOT / ".pre-commit-hooks.yaml").read_text(encoding="utf-8"))
        check = hooks["mcp-vol-check"]
        scan = hooks["mcp-vol-scan"]

        # Guard: mcp-vol-scan stays single-invocation with pass_filenames: false.
        self.assertEqual(scan["entry"], "mcp-vol scan")
        self.assertEqual(scan["pass_filenames"], "false")

        entry = str(check["entry"])
        args = list(check["args"])  # type: ignore[arg-type]
        self.assertNotEqual(entry, "mcp-vol check")

        if os.name == "posix" and shutil.which("sh"):
            with tempfile.TemporaryDirectory() as tmp:
                tmp_path = Path(tmp)
                log_file = tmp_path / "calls.jsonl"
                helper = tmp_path / "mock_mcp_vol.py"
                helper.write_text(
                    "import json, os, sys\n"
                    "args = sys.argv[1:]\n"
                    "if not args or args[0] != 'check':\n"
                    "    sys.stderr.write('expected check subcommand\\n')\n"
                    "    sys.exit(2)\n"
                    "value_opts = {'--stdio','--http','--timeout-secs','--config','--format',"
                    "'--max-findings','--fail-on','--collision-threshold','--max-tool-tokens',"
                    "'--max-catalog-tokens','--disable','--header','--bearer-token-env','--ca-cert'}\n"
                    "flags, files = [], []\n"
                    "i, after_dd = 1, False\n"
                    "while i < len(args):\n"
                    "    a = args[i]\n"
                    "    if not after_dd and a == '--':\n"
                    "        after_dd = True; i += 1; continue\n"
                    "    if not after_dd and a in value_opts:\n"
                    "        flags.extend(args[i:i+2]); i += 2; continue\n"
                    "    if not after_dd and a.startswith('-'):\n"
                    "        flags.append(a); i += 1; continue\n"
                    "    files.append(a); i += 1\n"
                    "if len(files) != 1:\n"
                    "    sys.stderr.write(f'unexpected positional args: {files}\\n')\n"
                    "    sys.exit(2)\n"
                    "with open(os.environ['MOCK_LOG'], 'a', encoding='utf-8') as fh:\n"
                    "    fh.write(json.dumps({'flags': flags, 'file': files[0]}) + '\\n')\n"
                    "if 'corrupt' in files[0]:\n"
                    "    sys.exit(2)\n"
                    "if 'bad' in files[0]:\n"
                    "    sys.exit(1)\n",
                    encoding="utf-8",
                )
                wrapper = tmp_path / "mcp-vol"
                wrapper.write_text(
                    f"#!/bin/sh\nexec {shlex.quote(sys.executable)} {shlex.quote(str(helper))} \"$@\"\n",
                    encoding="utf-8",
                )
                wrapper.chmod(0o755)
                env = {
                    **os.environ,
                    "PATH": f"{tmp_path}:{os.environ.get('PATH', '')}",
                    "MOCK_LOG": str(log_file),
                }

                def run_hook(hook_args: list[str], files: list[str]) -> tuple[int, list[dict[str, object]]]:
                    if log_file.exists():
                        log_file.unlink()
                    cmd = shlex.split(entry) + hook_args + files
                    res = subprocess.run(cmd, env=env, capture_output=True, text=True, encoding="utf-8", check=False)
                    calls = (
                        [json.loads(line) for line in log_file.read_text(encoding="utf-8").splitlines()]
                        if log_file.exists()
                        else []
                    )
                    return res.returncode, calls

                # Multiple clean files including spaces in path.
                rc, calls = run_hook(args, ["a.json", "dir with space/b.json"])
                self.assertEqual(rc, 0)
                self.assertEqual([c["file"] for c in calls], ["a.json", "dir with space/b.json"])
                self.assertTrue(all(c["flags"] == args for c in calls))

                # Failing second file still audits all files and returns exit 1.
                rc, calls = run_hook(args, ["a.json", "bad.json"])
                self.assertEqual(rc, 1)
                self.assertEqual([c["file"] for c in calls], ["a.json", "bad.json"])

                # Exit 2 dominates exit 1.
                rc, calls = run_hook(args, ["bad.json", "corrupt.json"])
                self.assertEqual(rc, 2)
                self.assertEqual([c["file"] for c in calls], ["bad.json", "corrupt.json"])

                # Custom args with --option=value, boolean flag, and explicit `--` separator.
                custom = ["--disable", "VOL013", "--format=markdown", "--compact", "--"]
                rc, calls = run_hook(custom, ["-odd.json", "b.json"])
                self.assertEqual(rc, 0)
                self.assertEqual([c["file"] for c in calls], ["-odd.json", "b.json"])
                self.assertTrue(all(c["flags"] == custom[:-1] for c in calls))


class DocsConsistencyTest(unittest.TestCase):
    def test_f25_docs_and_scaffolds_consistency(self):
        cargo = (bp.ROOT / "Cargo.toml").read_text(encoding="utf-8")
        m = re.search(r'^version\s*=\s*"(\d+\.\d+)\.\d+"', cargo.split("[workspace.package]", 1)[-1], re.M)
        self.assertIsNotNone(m)
        minor = m.group(1)
        expected_dep = f'mcp-vol = {{ version = "{minor}", features = ["rmcp"] }}'

        for rel in (
            "README.md",
            "llms.txt",
            "llms-full.txt",
            "crates/mcp-vol/src/lib.rs",
            "crates/mcp-vol-cli/src/main.rs",
        ):
            text = (bp.ROOT / rel).read_text(encoding="utf-8")
            self.assertIn(expected_dep, text, f"{rel} missing {expected_dep}")
            self.assertNotIn('mcp-vol = { version = "0.1"', text, f"{rel} still mentions 0.1")

        llms_full = (bp.ROOT / "llms-full.txt").read_text(encoding="utf-8")
        self.assertNotIn("with_disabled_rules", llms_full)
        self.assertIn('.disable_rule("VOL013")', llms_full)
        self.assertIn("`D` (\u22651.8), `F` (<1.8)", llms_full)
        self.assertNotIn("(\u22651.5)", llms_full)
        err_line = next(l for l in llms_full.splitlines() if l.startswith("Error codes:"))
        self.assertIn("`NO_TOOLS_FOUND`", err_line)
        self.assertIn("`INVALID_REPORT`", err_line)

        main_rs = (bp.ROOT / "crates/mcp-vol-cli/src/main.rs").read_text(encoding="utf-8")
        self.assertNotIn('with the fixed `{"tools":[...]}` catalog', main_rs)

        security = (bp.ROOT / "SECURITY.md").read_text(encoding="utf-8")
        self.assertNotIn("when an `Authorization` header would travel over plain `http://`", security)
        self.assertIn("custom request header", security)


if __name__ == "__main__":
    unittest.main()
