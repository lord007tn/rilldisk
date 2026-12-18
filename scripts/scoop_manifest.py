"""Write a local Scoop candidate from a finalized release. No upload."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import zipfile

from package_release import SOURCE, archive_name, sha


def build(directory):
    manifest = json.loads((directory / "BUILD-MANIFEST.json").read_text(encoding="utf-8"))
    version = manifest["version"]
    tag = manifest["release_tag"]
    if not re.fullmatch(r"\d+\.\d+\.\d+", version) or tag != f"v{version}":
        raise ValueError("Choose a stable release")
    architectures = {}
    targets = {"x86_64-pc-windows-msvc": "64bit", "aarch64-pc-windows-msvc": "arm64"}
    for item in manifest["targets"]:
        target = item["target"]
        if target not in targets:
            continue
        name = archive_name(tag, target)
        archive = directory / name
        digest = sha(archive)
        if item["archive"] != name or item["archive_sha256"] != digest:
            raise ValueError(f"Archive mismatch for {target}")
        with zipfile.ZipFile(archive) as package:
            for exe in ("rilldisk.exe", "rilldisk-desktop.exe"):
                with package.open(exe) as binary:
                    actual = hashlib.file_digest(binary, "sha256").hexdigest()
                if item["executables_sha256"][exe] != actual:
                    raise ValueError(f"Executable mismatch for {target}")
        architectures[targets[target]] = {
            "url": f"{SOURCE}/releases/download/{tag}/{name}", "hash": digest,
        }
    if "64bit" not in architectures:
        raise ValueError("Missing Windows x64 package")
    return {
        "version": version,
        "description": "Native disk analyzer with reviewed cleanup, CLI and local MCP server",
        "homepage": SOURCE, "license": "AGPL-3.0-only",
        "architecture": architectures, "bin": "rilldisk.exe",
        "shortcuts": [["rilldisk-desktop.exe", "RillDisk"]],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    data = build(args.directory)
    with args.output.open("x", encoding="utf-8", newline="\n") as output:
        json.dump(data, output, indent=4)
        output.write("\n")
