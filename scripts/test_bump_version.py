import unittest

from bump_version import bump, package_fields, rewrite

TOML = """[package]
name = "demo"
version = "0.2.0"
edition = "2024"

[dependencies]
serde = { version = "1.0.1", features = ["derive"] }

[profile.dist]
inherits = "release"
"""

LOCK = """version = 4

[[package]]
name = "demo"
version = "0.2.0"
dependencies = [
 "other",
]

[[package]]
name = "other"
version = "0.2.0"
"""


class BumpTests(unittest.TestCase):
    def test_each_part(self):
        self.assertEqual(bump("0.2.9", "patch"), "0.2.10")
        self.assertEqual(bump("0.2.9", "minor"), "0.3.0")
        self.assertEqual(bump("0.2.9", "major"), "1.0.0")

    def test_refuses_prerelease_and_unknown_part(self):
        with self.assertRaises(ValueError):
            bump("0.3.0-rc.1", "patch")
        with self.assertRaises(ValueError):
            bump("0.3.0", "huge")

    def test_package_fields_ignores_dependency_versions(self):
        self.assertEqual(package_fields(TOML), ("demo", "0.2.0"))

    def test_rewrite_touches_only_the_package_in_both_files(self):
        toml, lock, new = rewrite(TOML, LOCK, "minor")
        self.assertEqual(new, "0.3.0")
        self.assertEqual(toml, TOML.replace('version = "0.2.0"', 'version = "0.3.0"'))
        # `other` has the same version number and must stay as it was.
        self.assertIn('name = "demo"\nversion = "0.3.0"', lock)
        self.assertIn('name = "other"\nversion = "0.2.0"', lock)
        self.assertIn('serde = { version = "1.0.1"', toml)

    def test_crlf_files_keep_their_line_endings(self):
        toml, lock, _ = rewrite(TOML.replace("\n", "\r\n"), LOCK, "patch")
        self.assertEqual(toml.count("\r\n"), TOML.count("\n"))
        self.assertIn('version = "0.2.1"', toml)

    def test_lock_without_the_package_is_an_error(self):
        with self.assertRaises(ValueError):
            rewrite(TOML, LOCK.replace('name = "demo"', 'name = "renamed"'), "patch")


if __name__ == "__main__":
    unittest.main()
