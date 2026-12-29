"""Packaging preflight unit tests with synthetic bundles and mocked signing output."""
import datetime
import importlib.util
import pathlib
import plistlib
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "scripts/check-macos-store-bundle.py"
spec = importlib.util.spec_from_file_location("store_preflight", SCRIPT)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


class MacStorePackagingTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.app = pathlib.Path(self.temp.name) / "Oyna.app"
        self.contents = self.app / "Contents"
        self.contents.mkdir(parents=True)
        self.info = {"CFBundleIdentifier": gate.STORE_ID, "CFBundleShortVersionString": "1.0", "CFBundleVersion": "1", "CFBundlePackageType": "APPL", "CFBundleExecutable": "OynaFixture", "LSMinimumSystemVersion": "27.2"}
        (self.contents / "MacOS").mkdir()
        self.executable = self.contents / "MacOS/OynaFixture"
        self.executable.write_bytes(bytes.fromhex("cffaedfe") + b"fixture")
        self.min_os = "27.2"
        self.write_info()
        (self.contents / "embedded.provisionprofile").write_bytes(b"synthetic profile for metadata-only fixture")
        self.entitlements = {"com.apple.security.app-sandbox": True}
        self.profile = {"TeamIdentifier": [gate.TEAM], "Entitlements": {"com.apple.application-identifier": f"{gate.TEAM}.{gate.STORE_ID}"}, "ExpirationDate": datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None) + datetime.timedelta(days=30)}
        self.details = f"Authority=Apple Distribution: Fixture ({gate.TEAM})\nTeamIdentifier={gate.TEAM}\n"
        self.verify_rc = 0
        mock = patch.object(gate, "run", side_effect=self.signing_output)
        mock.start()
        self.addCleanup(mock.stop)

    def write_info(self):
        (self.contents / "Info.plist").write_bytes(plistlib.dumps(self.info))

    def signing_output(self, *command):
        if command[0] == "/usr/bin/xcrun":
            return subprocess.CompletedProcess(command, 0, f"    minos {self.min_os}\n".encode(), b"")
        if command[0] == "/usr/bin/security":
            return subprocess.CompletedProcess(command, 0, plistlib.dumps(self.profile), b"")
        if "--verify" in command:
            return subprocess.CompletedProcess(command, self.verify_rc, b"", b"")
        if "--entitlements" in command:
            return subprocess.CompletedProcess(command, 0, plistlib.dumps(self.entitlements), b"")
        return subprocess.CompletedProcess(command, 0, b"", self.details.encode())

    def assert_rejected(self, text):
        self.assertTrue(any(text in message for message in gate.inspect(self.app)), gate.inspect(self.app))

    def test_synthetic_valid_metadata(self):
        self.assertEqual(gate.inspect(self.app), [])

    def test_wrong_identity(self):
        self.info["CFBundleIdentifier"] = "oyna.abugeek.macos"
        self.write_info()
        self.assert_rejected("Bundle ID")

    def test_unsandboxed(self):
        self.entitlements.clear()
        self.assert_rejected("App Sandbox")

    def test_missing_profile(self):
        (self.contents / "embedded.provisionprofile").unlink()
        self.assert_rejected("provisioning profile")

    def test_wrong_profile_team(self):
        self.profile["TeamIdentifier"] = ["OTHERTEAM0"]
        self.assert_rejected("profile does not match the intended")

    def test_wrong_profile_app(self):
        self.profile["Entitlements"]["com.apple.application-identifier"] = "OTHERTEAM0.other.app"
        self.assert_rejected("profile does not match the Store")

    def test_expired_profile(self):
        self.profile["ExpirationDate"] = datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None) - datetime.timedelta(days=1)
        self.assert_rejected("profile is expired")

    def test_development_profile(self):
        self.profile["Entitlements"]["get-task-allow"] = True
        self.assert_rejected("Development provisioning profile")

    def test_nonapp_bundle(self):
        self.info["CFBundlePackageType"] = "FOO!"
        self.write_info()
        self.assert_rejected("Bundle type")

    def test_missing_main_executable(self):
        self.executable.unlink()
        self.assert_rejected("main Mach-O executable")

    def test_unexpected_renamed_native_binary(self):
        (self.contents / "unrelated").write_bytes(bytes.fromhex("cffaedfe") + b"fixture")
        self.assert_rejected("Unexpected embedded executable")

    def test_unexpected_symlink(self):
        (self.contents / "linked").symlink_to(self.executable)
        self.assert_rejected("Unexpected symlink")

    def test_incorrect_os_floor(self):
        self.info["LSMinimumSystemVersion"] = "13.0"
        self.write_info()
        self.assert_rejected("requires newer macOS")

    def test_host_only_helper(self):
        (self.contents / "oyna-privileged").touch()
        self.assert_rejected("Host-only component")

    def test_launch_daemon(self):
        (self.contents / "Library/LaunchDaemons").mkdir(parents=True)
        self.assert_rejected("Host-only component")

    def test_setuid_file(self):
        binary = self.contents / "fixture"
        binary.touch()
        binary.chmod(0o4755)
        self.assert_rejected("Privileged file mode")

    def test_direct_distribution(self):
        self.details = f"Authority=Developer ID Application: Fixture ({gate.TEAM})\nTeamIdentifier={gate.TEAM}\n"
        self.assert_rejected("Mac App Store distribution")

    def test_wrong_team(self):
        self.details = "Authority=Apple Distribution: Fixture (OTHERTEAM0)\nTeamIdentifier=OTHERTEAM0\n"
        self.assert_rejected("Signing team")

    def test_debug_entitlement(self):
        self.entitlements["com.apple.security.get-task-allow"] = True
        self.assert_rejected("debugging entitlement")

    def test_temporary_exception(self):
        self.entitlements["com.apple.security.temporary-exception.files.home-relative-path.read-only"] = ["/fixture"]
        self.assert_rejected("sandbox exceptions")

    def test_signature_failure(self):
        self.verify_rc = 1
        self.assert_rejected("signature verification failed")


if __name__ == "__main__":
    unittest.main()
