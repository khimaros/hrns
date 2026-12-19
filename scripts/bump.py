#!/usr/bin/env python3
"""file-only version bumper (defaults to minor bump: X.Y.Z -> X.(Y+1).0, no git mutations)."""

import argparse
import pathlib
import re
import sys
import tomllib

SEMVER_RE = re.compile(r"^([0-9]+)\.([0-9]+)\.([0-9]+)$")
CARGO_VER_RE = re.compile(r'(?m)^(\s*version\s*=\s*")([0-9]+\.[0-9]+\.[0-9]+)(")')
LOCK_PKG_RE = re.compile(r"(?m)(?=^\[\[package\]\]$)")
LOCK_NAME_RE = re.compile(r'(?m)^name\s*=\s*"([^"]+)"$')
LOCK_SOURCE_RE = re.compile(r"(?m)^source\s*=")


def compute_next_version(current: str, level: str, explicit: str | None) -> str:
    """compute target X.Y.Z version from current version, level (minor default), or explicit."""
    if explicit:
        clean = explicit.lstrip("v")
        if not SEMVER_RE.match(clean):
            raise ValueError(f"invalid version {explicit!r}; expected X.Y.Z")
        return clean
    m = SEMVER_RE.match(current)
    if not m:
        raise ValueError(f"cannot parse current version {current!r}")
    major, minor, patch = int(m.group(1)), int(m.group(2)), int(m.group(3))
    if level == "major":
        return f"{major + 1}.0.0"
    if level == "minor":
        return f"{major}.{minor + 1}.0"
    if level == "patch":
        return f"{major}.{minor}.{patch + 1}"
    raise ValueError(f"unknown level {level!r}; expected patch, minor, or major")


def update_cargo_lock(lock_path: pathlib.Path, bumped: dict[str, tuple[str, str]]) -> None:
    """update local workspace package versions in Cargo.lock without touching third-party pins."""
    text = lock_path.read_text(encoding="utf-8")
    parts = LOCK_PKG_RE.split(text)
    updated_parts: list[str] = []
    for part in parts:
        if not part.startswith("[[package]]"):
            updated_parts.append(part)
            continue
        name_m = LOCK_NAME_RE.search(part)
        if name_m and not LOCK_SOURCE_RE.search(part):
            pkg_name = name_m.group(1)
            if pkg_name in bumped:
                old_ver, new_ver = bumped[pkg_name]
                part = re.sub(
                    rf'(?m)^(version\s*=\s*"){re.escape(old_ver)}(")$',
                    rf"\g<1>{new_ver}\g<2>",
                    part,
                    count=1,
                )
        for pkg_name, (old_ver, new_ver) in bumped.items():
            part = part.replace(f'"{pkg_name} {old_ver}"', f'"{pkg_name} {new_ver}"')
        updated_parts.append(part)
    lock_path.write_text("".join(updated_parts), encoding="utf-8")


def bump_cargo(root: pathlib.Path, level: str, explicit: str | None) -> tuple[str, str]:
    """bump Cargo.toml (plus workspace member manifests) and local Cargo.lock entries."""
    root_manifest = root / "Cargo.toml"
    text = root_manifest.read_text(encoding="utf-8")
    m = CARGO_VER_RE.search(text)
    if not m:
        raise ValueError('no version = "X.Y.Z" found in Cargo.toml')
    old_ver = m.group(2)
    new_ver = compute_next_version(old_ver, level, explicit)
    root_manifest.write_text(
        CARGO_VER_RE.sub(rf"\g<1>{new_ver}\g<3>", text, count=1),
        encoding="utf-8",
    )
    data = tomllib.loads(text)
    bumped: dict[str, tuple[str, str]] = {}
    if pkg_name := data.get("package", {}).get("name"):
        bumped[pkg_name] = (old_ver, new_ver)
    for member in data.get("workspace", {}).get("members", []):
        member_manifest = root / member / "Cargo.toml"
        if not member_manifest.is_file():
            continue
        member_text = member_manifest.read_text(encoding="utf-8")
        member_data = tomllib.loads(member_text)
        member_name = member_data.get("package", {}).get("name")
        if member_m := CARGO_VER_RE.search(member_text):
            member_old = member_m.group(2)
            member_manifest.write_text(
                CARGO_VER_RE.sub(rf"\g<1>{new_ver}\g<3>", member_text, count=1),
                encoding="utf-8",
            )
            if member_name:
                bumped[member_name] = (member_old, new_ver)
        elif member_name:
            bumped[member_name] = (old_ver, new_ver)
    lock_path = root / "Cargo.lock"
    if lock_path.is_file() and bumped:
        update_cargo_lock(lock_path, bumped)
    return old_ver, new_ver


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="bump project version (file-only, no git mutations)."
    )
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path.cwd())
    parser.add_argument(
        "--level", choices=("patch", "minor", "major"), default="minor"
    )
    parser.add_argument("--version", default=None, help="explicit target version X.Y.Z")
    args = parser.parse_args(argv)

    root = args.root.resolve()
    if not (root / "Cargo.toml").is_file():
        print("error: Cargo.toml not found", file=sys.stderr)
        return 1

    old_v, new_v = bump_cargo(root, args.level, args.version)
    print(f"bumped version: {old_v} -> {new_v}")
    print("next steps (after reviewing git diff and running make precommit):")
    print(
        f'  git commit -am "release v{new_v}" && git tag v{new_v} && git push && git push origin v{new_v}'
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
