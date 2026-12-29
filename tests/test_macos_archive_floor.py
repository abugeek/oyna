"""Mach-O archive deployment minimum metadata checks, synthetic fixtures only."""
import importlib.util
import pathlib
import unittest

path = pathlib.Path(__file__).resolve().parents[1] / 'scripts/check-macos-archive-floor.py'
spec = importlib.util.spec_from_file_location('floor_gate', path)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


def member(name, minimum='13.0', platform='1'):
    return f'fixture.a({name}):\nLoad command 0\n      cmd LC_BUILD_VERSION\n platform {platform}\n    minos {minimum}\n'


class ArchiveFloorTests(unittest.TestCase):
    def test_old_and_current_floor_valid(self):
        self.assertEqual(gate.inspect_load_commands(['__.SYMDEF','a.o','b.o'], member('a.o','11.0')+member('b.o'),'13.0'), (0,{'11.0':1,'13.0':1}))

    def test_higher_floor_fails(self):
        self.assertEqual(gate.inspect_load_commands(['a.o'],member('a.o','27.2'),'13.0')[0],1)

    def test_missing_object_is_not_accepted(self):
        with self.assertRaises(ValueError):
            gate.inspect_load_commands(['a.o','b.o'],member('a.o'),'13.0')

    def test_wrong_platform_is_not_accepted(self):
        with self.assertRaises(ValueError):
            gate.inspect_load_commands(['a.o'],member('a.o',platform='2'),'13.0')

    def test_missing_minimum_is_not_accepted(self):
        with self.assertRaises(ValueError):
            gate.inspect_load_commands(['a.o'],'fixture.a(a.o):\nLoad command 0\n      cmd LC_SEGMENT_64\n','13.0')

    def test_legacy_macos_version_load_command(self):
        text='fixture.a(a.o):\nLoad command 0\n      cmd LC_VERSION_MIN_MACOSX\n  version 10.15\n'
        self.assertEqual(gate.inspect_load_commands(['a.o'],text,'13.0'),(0,{'10.15':1}))

    def test_all_member_occurrences_are_accounted(self):
        with self.assertRaises(ValueError):
            gate.inspect_load_commands(['a.o','a.o'],member('a.o'),'13.0')


if __name__ == '__main__':
    unittest.main()
