#!/usr/bin/env python3
"""Validate the macOS and native Windows artifacts before release."""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import zipfile
from pathlib import Path

WINDOWS_MACHINES = {"x64": 0x8664, "arm64": 0xAA64}
WINDOWS_EXECUTABLES = {"beek.exe", "beek-selection-host.exe"}


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def pe_machine(data: bytes) -> int | None:
    if len(data) < 64 or data[:2] != b"MZ":
        return None
    offset = int.from_bytes(data[60:64], "little")
    if offset < 64 or offset + 6 > len(data) or data[offset:offset + 4] != b"PE\0\0":
        return None
    return int.from_bytes(data[offset + 4:offset + 6], "little")


def validate_windows(folder, version, architecture, formal, public_preview):
    errors = []
    prefix = f"BeeK-v{version}-windows-{architecture}"
    setup_name = f"{prefix}-setup.exe"
    hashes = {}
    try:
        with zipfile.ZipFile(folder / f"{prefix}.zip") as archive:
            members = archive.namelist()
            manifest = json.loads(archive.read("manifest.json"))
            if manifest.get("version") != version or manifest.get("mode") != "portable":
                errors.append("wrong Windows manifest version/mode")
            if manifest.get("architecture") != architecture:
                errors.append("wrong Windows manifest architecture")
            distribution = manifest.get("distribution")
            if public_preview and distribution not in ("formal-signed", "public-preview-unsigned"):
                errors.append("internal build is not a public Windows preview")
            if formal and distribution != "formal-signed":
                errors.append("unsigned preview cannot be published")
            listed = {entry["name"] for entry in manifest["files"]}
            if not WINDOWS_EXECUTABLES.issubset(listed):
                errors.append("incomplete Windows executable pair")
            if len(members) != len(listed) + 1 or set(members) != listed | {"manifest.json"}:
                errors.append("unlisted, duplicate or missing payload files")
            for entry in manifest["files"]:
                name = entry["name"]
                if name in (".", "..") or "/" in name or "\\" in name:
                    errors.append("nested or unsafe payload path")
                    continue
                data = archive.read(name)
                hashes[name] = sha256(data)
                if hashes[name] != entry["sha256"]:
                    errors.append("payload hash mismatch: " + name)
                if name in WINDOWS_EXECUTABLES and pe_machine(data) != WINDOWS_MACHINES[architecture]:
                    errors.append("wrong Windows executable architecture: " + name)
    except (OSError, ValueError, KeyError, zipfile.BadZipFile):
        errors.append("invalid Windows package manifest")
    if formal:
        try:
            report = json.loads((folder / f"windows-{architecture}-signatures.json").read_text())
            hashes[setup_name] = sha256((folder / setup_name).read_bytes())
            for name in sorted(WINDOWS_EXECUTABLES | {setup_name}):
                item = report["files"][name]
                if item["status"] != "Valid" or item["thumbprint"] != report["expected_thumbprint"]:
                    errors.append("invalid Windows signature: " + name)
                if item["sha256"] != hashes[name]:
                    errors.append("signature attestation asset mismatch: " + name)
            if not report.get("signed_uninstaller"):
                errors.append("unsigned uninstaller")
        except (OSError, ValueError, KeyError):
            errors.append("missing or invalid Windows signature attestation")
    return [f"Windows {architecture}: {error}" for error in errors]


def validate(folder: Path, version: str, formal=True, public_preview=False):
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        return ["invalid release version"]
    errors = []
    names = [f"BeeK-v{version}.zip", f"BeeK-v{version}.dmg"]
    names.extend(
        f"BeeK-v{version}-windows-{arch}{suffix}"
        for arch in WINDOWS_MACHINES
        for suffix in (".zip", "-setup.exe")
    )
    for name in names:
        file = folder / name
        checksum = folder / f"{name}.sha256"
        if not file.is_file() or not checksum.is_file():
            errors.append("missing required asset/checksum: " + name)
            continue
        if checksum.read_text().strip() != f"{sha256(file.read_bytes())}  {name}":
            errors.append("asset checksum mismatch: " + name)
    for architecture in WINDOWS_MACHINES:
        errors.extend(validate_windows(folder, version, architecture, formal, public_preview))
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--version", required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--internal-preview", action="store_true")
    mode.add_argument("--allow-unsigned-windows", action="store_true")
    args = parser.parse_args()
    errors = validate(
        args.directory, args.version,
        not (args.internal_preview or args.allow_unsigned_windows),
        args.allow_unsigned_windows,
    )
    for error in errors:
        print("NOT PASS: " + error)
    return 1 if errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
