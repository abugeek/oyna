"""Signing selection tests: no Keychain calls and no cryptographic material."""
import importlib.util
import pathlib
import unittest

path = pathlib.Path(__file__).resolve().parents[1] / 'scripts/resolve-apple-signing.py'
spec = importlib.util.spec_from_file_location('resolve_signing', path)
selector = importlib.util.module_from_spec(spec)
spec.loader.exec_module(selector)

TEAM = selector.TEAM
OTHER = 'OTHERTEAM0'
DEV = ('A'*40, 'Apple Development: Fixture (FAKE-ID)', TEAM)
WRONG_DEV = ('B'*40, 'Apple Development: Another', OTHER)
DIST = ('C'*40, 'Apple Distribution: Fixture', TEAM)
DIRECT = ('D'*40, 'Developer ID Application: Fixture', TEAM)


class IdentitySelectionTests(unittest.TestCase):
    def test_correct_team_even_if_wrong_team_precedes_it(self):
        self.assertEqual(selector.resolve([WRONG_DEV, DEV], TEAM, 'development'), DEV[0])

    def test_exact_kind(self):
        self.assertEqual(selector.resolve([DEV, DIST, DIRECT], TEAM, 'developer-id'), DIRECT[0])
        self.assertEqual(selector.resolve([DEV, DIST, DIRECT], TEAM, 'distribution'), DIST[0])

    def test_wrong_team_explicit_fingerprint(self):
        with self.assertRaises(ValueError):
            selector.resolve([WRONG_DEV, DEV], TEAM, 'development', WRONG_DEV[0])

    def test_wrong_type_explicit_label(self):
        with self.assertRaises(ValueError):
            selector.resolve([DEV, DIRECT], TEAM, 'developer-id', DEV[1])

    def test_no_valid_identity(self):
        with self.assertRaises(ValueError):
            selector.resolve([WRONG_DEV], TEAM, 'development')

    def test_ambiguous_identity_fails_closed(self):
        extra = ('E'*40, 'Apple Development: Other matching', TEAM)
        with self.assertRaises(ValueError):
            selector.resolve([DEV, extra], TEAM, 'development')
        self.assertEqual(selector.resolve([DEV, extra], TEAM, 'development', DEV[0].lower()), DEV[0])

    def test_duplicate_certificate_record_is_not_ambiguous(self):
        self.assertEqual(selector.resolve([DEV, DEV], TEAM, 'development'), DEV[0])

    def test_label_selection(self):
        self.assertEqual(selector.resolve([DEV], TEAM, 'development', DEV[1]), DEV[0])


if __name__ == '__main__':
    unittest.main()
