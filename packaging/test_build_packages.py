"""Tests for packaging/build_packages.py (run: python3 -m unittest discover -s packaging)."""

from __future__ import annotations

import base64
import hashlib
import io
import json
import stat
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
                pkg = tmp / "out" / bp.npm_platform_name(row)
                manifest = json.loads((pkg / "package.json").read_text())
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
        self.assertIn("`mcp-vol-${process.platform}-${process.arch}`", launcher)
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


if __name__ == "__main__":
    unittest.main()
