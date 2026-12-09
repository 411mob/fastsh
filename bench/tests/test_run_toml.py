import subprocess
import sys
import tomllib
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'bench'))
from toml_str import toml_str


class TomlStringTests(unittest.TestCase):
    def test_subprocess_path_round_trip(self):
        value = '/tmp/a b/😀𝄞/ü"q\\x'
        output = subprocess.check_output(
            ['python3', '-I', str(ROOT / 'bench/toml_str.py'), value], text=True
        ).strip()
        self.assertEqual(tomllib.loads('k=' + output)['k'], value)
        self.assertEqual(tomllib.loads('args=["--root",' + output + ']')['args'], ['--root', value])
        self.assertNotRegex(output, r'\\u[dD][89aAbB][0-9a-fA-F]{2}')

    def test_control_and_non_bmp_round_trip(self):
        for value in ('control\x00\x01\x1f\x7f end', '😀'):
            with self.subTest(value=value):
                self.assertEqual(tomllib.loads('k=' + toml_str(value))['k'], value)


if __name__ == '__main__':
    unittest.main()
