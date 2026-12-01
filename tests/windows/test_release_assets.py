import hashlib
import importlib.util
import json
import tempfile
import unittest
import zipfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "scripts/windows/release_assets.py"
spec = importlib.util.spec_from_file_location("release_assets", SCRIPT)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

VERSION = "1.1.7"
MACHINES = {"x64": 0x8664, "arm64": 0xAA64}


def write_checksum(path):
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    path.with_name(path.name + ".sha256").write_text(f"{digest}  {path.name}\n")


def windows_zip(folder, arch, distribution="public-preview-unsigned", executable_arch=None):
    pe_header = bytearray(70)
    pe_header[:2] = b"MZ"
    pe_header[60:64] = (64).to_bytes(4, "little")
    pe_header[64:68] = b"PE\0\0"
    pe_header[68:70] = MACHINES[executable_arch or arch].to_bytes(2, "little")
    payload = {name: bytes(pe_header) for name in ("beek.exe", "beek-selection-host.exe")}
    manifest = {
        "version": VERSION, "mode": "portable", "distribution": distribution, "architecture": arch,
        "files": [
            {"name": name, "sha256": hashlib.sha256(data).hexdigest()}
            for name, data in payload.items()
        ],
    }
    path = folder / f"BeeK-v{VERSION}-windows-{arch}.zip"
    with zipfile.ZipFile(path, "w") as archive:
        for name, data in payload.items():
            archive.writestr(name, data)
        archive.writestr("manifest.json", json.dumps(manifest))
    write_checksum(path)


class Assets(unittest.TestCase):
    def test_missing_platform_preview_wrong_machine_and_tamper_are_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            self.assertTrue(gate.validate(folder, VERSION))
            for suffix in (".zip", ".dmg", "-windows-x64-setup.exe", "-windows-arm64-setup.exe"):
                path = folder / f"BeeK-v{VERSION}{suffix}"
                path.write_bytes(b"public fixture")
                write_checksum(path)
            windows_zip(folder, "x64")
            self.assertTrue(any("missing required asset" in e for e in gate.validate(folder, VERSION, False)))

            windows_zip(folder, "arm64", "internal-preview-unsigned")
            self.assertEqual(gate.validate(folder, VERSION, False), [])
            self.assertTrue(any("internal build" in e for e in gate.validate(folder, VERSION, False, True)))

            windows_zip(folder, "arm64", executable_arch="x64")
            self.assertTrue(any("wrong Windows executable architecture" in e for e in gate.validate(folder, VERSION, False, True)))
            windows_zip(folder, "arm64")
            self.assertEqual(gate.validate(folder, VERSION, False, True), [])
            self.assertTrue(any("unsigned preview" in e for e in gate.validate(folder, VERSION)))

            (folder / f"BeeK-v{VERSION}.dmg").write_bytes(b"changed")
            self.assertTrue(any("checksum mismatch" in e for e in gate.validate(folder, VERSION, False)))
