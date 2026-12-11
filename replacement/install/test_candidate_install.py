import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import candidate_install as ci

SCRIPT = Path(__file__).resolve().with_name("candidate_install.py")
LAYER = "XR_APILAYER_STRIDEBRIDGE_candidate"


class InstallerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fixture = tempfile.TemporaryDirectory(prefix="candidate-build-")
        root = Path(cls.fixture.name)
        cls.bundle = root / "stridebridge"
        for path in ci.VR_FILES:
            (cls.bundle / path).parent.mkdir(parents=True, exist_ok=True)
        (cls.bundle / ci.VR_FILES[0]).write_text(json.dumps({
            "name": "stridebridge", "resourceOnly": False, "directory": "",
        }))
        (cls.bundle / ci.VR_FILES[2]).write_text(json.dumps({
            "jsonid": "input_profile", "controller_type": "stridebridge_treadmill",
        }))
        cls.library = root / "libtest.so"
        subprocess.run(["cc", "-x", "c", "-shared", "-fPIC", "-o", str(cls.library), "-"],
                       input=b"void HmdDriverFactory(void) {}\nvoid xrNegotiateLoaderApiLayerInterface(void) {}\n",
                       check=True)
        (cls.bundle / ci.VR_FILES[1]).write_bytes(cls.library.read_bytes())

    @classmethod
    def tearDownClass(cls):
        cls.fixture.cleanup()

    def setUp(self):
        self.sandbox = tempfile.TemporaryDirectory(prefix="candidate-install-")
        self.addCleanup(self.sandbox.cleanup)
        self.base = Path(self.sandbox.name)
        self.home = self.base / "home"
        self.home.mkdir()
        self.root = self.base / "data with spaces"
        self.log = self.base / "registration.jsonl"
        self.env = dict(os.environ, HOME=str(self.home), XDG_DATA_HOME=str(self.root),
                        FAKE_LOG=str(self.log), PYTHONDONTWRITEBYTECODE="1")
        self.env.pop("FAKE_FAIL", None)
        self.reg = self.base / "fake vrpathreg"
        self.reg.write_text(
            "#!" + sys.executable + "\n"
            "import json, os, pathlib, sys\n"
            "assert len(sys.argv) == 3\n"
            "assert sys.argv[1] in ('adddriver', 'removedriver')\n"
            "p = pathlib.Path(sys.argv[2])\n"
            "assert (p / 'driver.vrdrivermanifest').is_file() or sys.argv[1] == 'removedriver'\n"
            "with open(os.environ['FAKE_LOG'], 'a') as f: f.write(json.dumps(sys.argv[1:]) + '\\n')\n"
            "sys.exit(7 if os.environ.get('FAKE_FAIL') == sys.argv[1] else 0)\n"
        )
        self.reg.chmod(0o700)
        self.manifest = self.base / "source.json"
        self.manifest_data = {
            "file_format_version": "1.0.0",
            "api_layer": {
                "name": LAYER, "library_path": "not-the-installed-path.so",
                "api_version": "1.0", "implementation_version": "1",
                "description": "Test candidate", "disable_environment": "DISABLE_TEST",
                "enable_environment": "ENABLE_TEST",
            },
        }
        self.manifest.write_text(json.dumps(self.manifest_data))

    def run_cli(self, *args, success=True):
        result = subprocess.run([sys.executable, str(SCRIPT), *map(str, args)],
                                env=self.env, text=True, capture_output=True)
        self.assertEqual(result.returncode, 0 if success else 1, result.stdout + result.stderr)
        return result

    def install_vr(self, success=True):
        return self.run_cli("install-openvr", "--bundle", self.bundle,
                            "--vrpathreg", self.reg, success=success)

    def remove_vr(self, success=True):
        return self.run_cli("uninstall-openvr", "--vrpathreg", self.reg, success=success)

    def install_xr(self, success=True):
        return self.run_cli("install-openxr", "--manifest", self.manifest, "--library",
                            self.library, "--layer-name", LAYER, success=success)

    def remove_xr(self, success=True):
        return self.run_cli("uninstall-openxr", success=success)

    def calls(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def test_openvr_registration_exact_files_and_unrelated_preserved(self):
        self.install_vr()
        installed = self.root / ci.VR_ROOT
        self.assertEqual(self.calls(), [["adddriver", str(installed)]])
        for source, target in zip(ci.VR_FILES, ci.VR_TARGETS):
            self.assertEqual((self.root / target).read_bytes(), (self.bundle / source).read_bytes())
        unrelated = installed / "unrelated.txt"
        unrelated.write_text("keep")
        self.install_vr(success=False)
        self.assertEqual(len(self.calls()), 1)
        self.remove_vr()
        self.assertEqual(self.calls()[-1], ["removedriver", str(installed)])
        self.assertTrue(unrelated.exists())
        self.assertTrue(all(not (self.root / target).exists() for target in ci.VR_TARGETS))
        self.remove_vr(success=False)
        self.assertEqual(len(self.calls()), 2)

    def test_failed_registration_preserves_recovery_and_failed_removal_keeps_files(self):
        self.env["FAKE_FAIL"] = "adddriver"
        self.install_vr(success=False)
        self.assertTrue((self.root / ci.VR_TARGETS[1]).is_file())
        self.env["FAKE_FAIL"] = "removedriver"
        self.remove_vr(success=False)
        self.assertTrue((self.root / ci.VR_TARGETS[1]).is_file())
        self.env.pop("FAKE_FAIL")
        self.remove_vr()
        self.assertEqual([item[0] for item in self.calls()], ["adddriver", "removedriver", "removedriver"])

    def test_modified_vr_file_blocks_deregistration(self):
        self.install_vr()
        (self.root / ci.VR_TARGETS[2]).write_text("modified")
        self.remove_vr(success=False)
        self.assertEqual(len(self.calls()), 1)
        self.assertTrue((self.root / ci.VR_TARGETS[0]).exists())

    def test_openxr_relative_path_and_source_unchanged(self):
        original = self.manifest.read_bytes()
        self.install_xr()
        destination = self.root / ci.XR_MANIFEST
        record = json.loads(destination.read_text())
        path = record["api_layer"]["library_path"]
        self.assertFalse(Path(path).is_absolute())
        self.assertEqual((destination.parent / path).resolve(), self.root / ci.XR_LIBRARY)
        self.assertEqual((destination.parent / path).read_bytes(), self.library.read_bytes())
        self.assertEqual(record["api_layer"]["enable_environment"], "ENABLE_TEST")
        self.assertEqual(record["api_layer"]["disable_environment"], "DISABLE_TEST")
        self.assertEqual(self.manifest.read_bytes(), original)
        other = destination.with_name("another.json")
        other.write_text("keep")
        self.remove_xr()
        self.assertTrue(other.exists())
        self.assertFalse(destination.exists())
        self.assertFalse((self.root / ci.XR_LIBRARY).exists())
        self.assertEqual(self.calls(), [])

    def test_default_home_and_relative_xdg_rejected(self):
        self.env["XDG_DATA_HOME"] = "relative"
        self.install_xr(success=False)
        self.env.pop("XDG_DATA_HOME")
        self.install_xr()
        self.assertTrue((self.home / ".local/share" / ci.XR_MANIFEST).is_file())
        self.remove_xr()

    def test_preexisting_manifest_never_overwritten_or_removed(self):
        destination = self.root / ci.XR_MANIFEST
        destination.parent.mkdir(parents=True)
        destination.write_text("foreign")
        self.install_xr(success=False)
        self.remove_xr(success=False)
        self.assertEqual(destination.read_text(), "foreign")
        self.assertFalse((self.root / ci.XR_LIBRARY).exists())

    def test_symlink_and_untrusted_path_rejected(self):
        foreign = self.base / "foreign"
        foreign.mkdir()
        parent = self.root / ci.XR_ROOT
        parent.parent.mkdir(parents=True)
        parent.symlink_to(foreign, target_is_directory=True)
        self.install_xr(success=False)
        self.assertEqual(list(foreign.iterdir()), [])
        parent.unlink()
        parent.mkdir()
        parent.chmod(0o777)
        self.install_xr(success=False)

    def test_uninstall_refuses_modified_manifest_or_symlink(self):
        self.install_xr()
        path = self.root / ci.XR_MANIFEST
        original = path.read_bytes()
        path.write_text("changed")
        self.remove_xr(success=False)
        self.assertTrue((self.root / ci.XR_LIBRARY).exists())
        path.unlink()
        foreign = self.base / "foreign.json"
        foreign.write_bytes(original)
        path.symlink_to(foreign)
        self.remove_xr(success=False)
        self.assertTrue(path.is_symlink())
        self.assertEqual(foreign.read_bytes(), original)

    def test_rejects_invalid_manifest_and_binary(self):
        del self.manifest_data["api_layer"]["disable_environment"]
        self.manifest.write_text(json.dumps(self.manifest_data))
        self.install_xr(success=False)
        self.manifest_data["api_layer"]["disable_environment"] = "DISABLE_TEST"
        self.manifest_data["file_format_version"] = "1.0.9"
        self.manifest.write_text(json.dumps(self.manifest_data))
        self.install_xr(success=False)
        self.manifest_data["file_format_version"] = "1.0.0"
        self.manifest_data["api_layer"]["functions"] = {
            "xrNegotiateLoaderApiLayerInterface": "missing_symbol"}
        self.manifest.write_text(json.dumps(self.manifest_data))
        self.install_xr(success=False)
        self.assertFalse((self.root / ci.XR_MANIFEST).exists())

    def test_receipt_cannot_name_arbitrary_files(self):
        self.install_xr()
        receipt = self.root / ci.STATE / "openxr.json"
        data = json.loads(receipt.read_text())
        outside = self.base / "outside.txt"
        outside.write_text("keep")
        data["files"]["../../outside.txt"] = ci.digest(outside.read_bytes())
        receipt.write_text(json.dumps(data))
        self.remove_xr(success=False)
        self.assertEqual(outside.read_text(), "keep")

    def test_atomic_publication_no_overwrite(self):
        p = self.root / "atomic"
        ci.publish(p, b"one", 0o600)
        with self.assertRaises(FileExistsError):
            ci.publish(p, b"two", 0o600)
        self.assertEqual(p.read_bytes(), b"one")
        self.assertEqual(list(self.root.iterdir()), [p])


if __name__ == "__main__":
    unittest.main()
