"""Verify the distributable SDK without sibling Framework crates or workspace metadata."""
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "target" / "independent-rust-sdk"
env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET))


def run(*args, cwd=ROOT, capture=False):
    return subprocess.run(args, cwd=cwd, env=env, check=True,
                          text=True, capture_output=capture).stdout


run("cargo", "package", "-p", "framework-sdk", "--allow-dirty", "--no-verify", "--locked")
archive = TARGET / "package" / "framework-sdk-0.1.0.crate"
with tempfile.TemporaryDirectory(prefix="framework-sdk-independent-") as temporary:
    destination = Path(temporary).resolve()
    assert ROOT not in destination.parents and destination != ROOT
    with tarfile.open(archive) as package:
        # Reject absolute/escaping paths before extracting a package we just built.
        for member in package.getmembers():
            resolved = (destination / member.name).resolve()
            assert destination in resolved.parents
            assert member.isfile() or member.isdir()
        package.extractall(destination, filter="data")
    sdk = destination / "framework-sdk-0.1.0"
    # Cargo package archives use normalized timestamps. Reusing an output directory
    # across extracted copies can otherwise retain binaries from an older package.
    # A fresh target also proves that no workspace build output is required.
    env["CARGO_TARGET_DIR"] = str(destination / "target")
    metadata = json.loads(run("cargo", "metadata", "--offline", "--locked", "--format-version", "1", cwd=sdk, capture=True))
    for package in metadata["packages"]:
        if package["name"] == "framework-sdk":
            assert Path(package["manifest_path"]).parent == sdk
        else:
            assert package["source"] and package["source"].startswith("registry+"), package["name"]
            assert not package["name"].startswith("framework-"), package["name"]
    run("cargo", "test", "--offline", "--locked", "--all-targets", cwd=sdk)
    run("cargo", "test", "--offline", "--locked", "--doc", cwd=sdk)
    # TemporaryDirectory cleanup is confined to the verified temporary root above.
print("Independent packed Rust SDK: dependency graph, tests, examples and doctests passed")
