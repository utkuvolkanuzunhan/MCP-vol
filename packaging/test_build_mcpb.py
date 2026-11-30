"""Tests for packaging/build_mcpb.py (run: python3 -m unittest discover -s packaging)."""

from __future__ import annotations

import io
import json
import re
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_mcpb as mb  # noqa: E402

VERSION = "9.8.7"


def fake_archives(directory: Path, version: str = VERSION) -> dict[str, bytes]:
    payloads = {}
    for target, _folder, exe, ext in mb.TARGETS:
        data = f"binary for {target}".encode()
        payloads[target] = data
        path = directory / f"mcp-vol-v{version}-{target}.{ext}"
        if ext == "zip":
            with zipfile.ZipFile(path, "w") as zf:
                zf.writestr(exe, data)
                zf.writestr("README.md", b"readme")
        else:
            with tarfile.open(path, "w:gz") as tf:
                for name, blob in ((f"./{exe}", data), ("./README.md", b"readme")):
                    info = tarfile.TarInfo(name)
                    info.size = len(blob)
                    info.mode = 0o755
                    tf.addfile(info, io.BytesIO(blob))
    return payloads


class ManifestTest(unittest.TestCase):
    def test_required_fields(self):
        m = mb.manifest(VERSION)
        for key in ("manifest_version", "name", "version", "description", "author", "server"):
            self.assertIn(key, m)
        self.assertEqual(m["version"], VERSION)
        self.assertEqual(m["server"]["type"], "binary")
        self.assertIn("name", m["author"])

    def test_launch_commands(self):
        cfg = mb.manifest(VERSION)["server"]["mcp_config"]
        self.assertEqual(cfg["command"], "/bin/sh")
        self.assertEqual(cfg["args"], ["${__dirname}/server/run.sh", "mcp"])
        win = cfg["platform_overrides"]["win32"]
        self.assertEqual(win["command"], "${__dirname}/server/win32-x64/mcp-vol.exe")
        self.assertEqual(win["args"], ["mcp"])

    def test_tools_match_mcp_server(self):
        src = (mb.ROOT / "crates" / "mcp-vol-cli" / "src" / "mcp_server.rs").read_text(encoding="utf-8")
        # Catalog fixtures in the unit tests are not served tools.
        src = src.split("#[cfg(test)]", 1)[0]
        served = set(re.findall(r'"name":\s*"([a-z_]+)"', src)) - {"mcp-vol"}
        self.assertEqual({name for name, _ in mb.TOOLS}, served)

    def test_launcher_folders_match_targets(self):
        script = (mb.HERE / "run.sh").read_text()
        self.assertIn('bin="$dir/$os-$cpu/mcp-vol"', script)
        unix = {folder for _t, folder, exe, _e in mb.TARGETS if exe == "mcp-vol"}
        self.assertEqual(unix, {f"{o}-{c}" for o in ("linux", "darwin") for c in ("x64", "arm64")})

    def test_launcher_is_valid_posix_sh(self):
        subprocess.run(["sh", "-n", str(mb.HERE / "run.sh")], check=True)


class BundleTest(unittest.TestCase):
    def test_bundle_layout_modes_and_reproducibility(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            payloads = fake_archives(tmp)
            out = mb.build(VERSION, tmp, tmp / "out" / "mcp-vol.mcpb")
            first = out.read_bytes()
            self.assertEqual(mb.build(VERSION, tmp, out).read_bytes(), first)

            with zipfile.ZipFile(out) as zf:
                names = zf.namelist()
                self.assertEqual(names[0], "manifest.json")
                self.assertEqual(json.loads(zf.read("manifest.json")), mb.manifest(VERSION))
                for target, folder, exe, _ext in mb.TARGETS:
                    name = f"server/{folder}/{exe}"
                    self.assertEqual(zf.read(name), payloads[target])
                    self.assertTrue((zf.getinfo(name).external_attr >> 16) & stat.S_IXUSR)
                self.assertTrue((zf.getinfo("server/run.sh").external_attr >> 16) & stat.S_IXUSR)
                self.assertIn("LICENSE-MIT", names)
                self.assertIn("LICENSE-APACHE", names)

    def test_missing_archive_fails_unless_allowed(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fake_archives(tmp)
            target, _f, _e, ext = mb.TARGETS[1]
            (tmp / f"mcp-vol-v{VERSION}-{target}.{ext}").unlink()
            with self.assertRaises(SystemExit):
                mb.build(VERSION, tmp, tmp / "a.mcpb")
            out = mb.build(VERSION, tmp, tmp / "b.mcpb", allow_missing=True)
            with zipfile.ZipFile(out) as zf:
                names = zf.namelist()
                self.assertNotIn("server/linux-arm64/mcp-vol", names)
                self.assertIn("server/linux-x64/mcp-vol", names)
                self.assertIn("server/run.sh", names)

    def test_version_must_match_cargo(self):
        with self.assertRaises(SystemExit):
            mb.main(["--version", "999.0.0", "--artifacts", ".", "--out", "x.mcpb", "--manifest-only"])


if __name__ == "__main__":
    unittest.main()
