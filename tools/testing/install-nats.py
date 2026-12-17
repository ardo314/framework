"""Install the pinned official test broker, verifying the archive before reading it."""
import hashlib
import io
import os
from pathlib import Path
import platform
import sys
import tarfile
import urllib.request
import zipfile

VERSION = "2.15.4"
ARCHIVES = {
    "Windows": ("windows-amd64.zip", "77775b4a249eaceb3c582c3332cd8861ad0588fbdfaef07107cacb8ab601530e"),
    "Linux": ("linux-amd64.tar.gz", "f18e89a0646174fef4eae3ba9f6e8bec96f277657f089f1c2e6b51d3f37b9d85"),
}


def main():
    if platform.machine().lower() not in ("amd64", "x86_64"):
        raise RuntimeError("this fixture installer supports x86-64 Windows/Linux")
    suffix, digest = ARCHIVES[platform.system()]
    archive = f"nats-server-v{VERSION}-{suffix}"
    with urllib.request.urlopen(f"https://github.com/nats-io/nats-server/releases/download/v{VERSION}/{archive}", timeout=60) as response:
        data = response.read(32 * 1024 * 1024)
    if hashlib.sha256(data).hexdigest() != digest:
        raise RuntimeError("NATS archive hash mismatch")
    executable = "nats-server.exe" if platform.system() == "Windows" else "nats-server"
    member = f"nats-server-v{VERSION}-{suffix.split('.')[0]}/{executable}"
    if suffix.endswith(".zip"):
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            binary = archive.read(member)
    else:
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
            source = archive.extractfile(member)
            if source is None:
                raise RuntimeError("broker executable missing")
            binary = source.read()
    directory = Path(sys.argv[1] if len(sys.argv) > 1 else "target/tools/nats").resolve()
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / executable
    target.write_bytes(binary)
    target.chmod(0o755)
    if os.environ.get("GITHUB_ENV"):
        with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
            env.write(f"NATS_SERVER_BIN={target}\n")
    print(target)


if __name__ == "__main__":
    main()
