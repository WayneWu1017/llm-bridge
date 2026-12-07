#!/usr/bin/env python3
"""Raise the package version in Cargo.toml and Cargo.lock and print the new version.

usage: bump_version.py <patch|minor|major> <Cargo.toml> <Cargo.lock>

Only plain `MAJOR.MINOR.PATCH` versions are handled; a pre-release suffix is an error,
so a human has to decide what to do with it.
"""
import re
import sys

PARTS = ("patch", "minor", "major")


def bump(version: str, part: str) -> str:
    m = re.fullmatch(r"(\d+)\.(\d+)\.(\d+)", version)
    if not m:
        raise ValueError(f"cannot bump '{version}': expected MAJOR.MINOR.PATCH")
    major, minor, patch = (int(x) for x in m.groups())
    if part == "major":
        return f"{major + 1}.0.0"
    if part == "minor":
        return f"{major}.{minor + 1}.0"
    if part == "patch":
        return f"{major}.{minor}.{patch + 1}"
    raise ValueError(f"unknown part '{part}': use one of {', '.join(PARTS)}")


def package_fields(cargo_toml: str) -> tuple[str, str]:
    """(name, version) from the [package] table."""
    section = re.search(r"^\[package\]\s*\n(.*?)(?=^\[|\Z)", cargo_toml, re.S | re.M)
    if not section:
        raise ValueError("no [package] table in Cargo.toml")
    name = re.search(r'^name\s*=\s*"([^"]+)"', section.group(1), re.M)
    version = re.search(r'^version\s*=\s*"([^"]+)"', section.group(1), re.M)
    if not (name and version):
        raise ValueError("[package] needs a name and a version")
    return name.group(1), version.group(1)


def rewrite(cargo_toml: str, cargo_lock: str, part: str) -> tuple[str, str, str]:
    """(new Cargo.toml, new Cargo.lock, new version)."""
    name, old = package_fields(cargo_toml)
    new = bump(old, part)
    toml_pat = re.compile(
        r'(^\[package\]\s*\n(?:(?!^\[).*\n)*?version\s*=\s*")' + re.escape(old) + '"',
        re.M,
    )
    new_toml, n = toml_pat.subn(lambda m: m.group(1) + new + '"', cargo_toml, count=1)
    if n != 1:
        raise ValueError("could not rewrite the version in Cargo.toml")
    lock_pat = re.compile(
        r'(^name = "' + re.escape(name) + r'"\nversion = ")' + re.escape(old) + '"', re.M
    )
    new_lock, n = lock_pat.subn(lambda m: m.group(1) + new + '"', cargo_lock, count=1)
    if n != 1:
        raise ValueError(f"could not find {name} {old} in Cargo.lock")
    return new_toml, new_lock, new


def main(argv: list[str]) -> int:
    if len(argv) != 4:
        print(__doc__, file=sys.stderr)
        return 2
    part, toml_path, lock_path = argv[1:]
    try:
        with open(toml_path, encoding="utf-8", newline="") as f:
            toml = f.read()
        with open(lock_path, encoding="utf-8", newline="") as f:
            lock = f.read()
        new_toml, new_lock, new = rewrite(toml, lock, part)
    except (ValueError, OSError) as e:
        print(f"error: {e}", file=sys.stderr)
        return 1
    with open(toml_path, "w", encoding="utf-8", newline="") as f:
        f.write(new_toml)
    with open(lock_path, "w", encoding="utf-8", newline="") as f:
        f.write(new_lock)
    print(new)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
