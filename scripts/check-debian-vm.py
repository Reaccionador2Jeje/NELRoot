"""Smoke-test the real TCG boot and APT in a temporary, private VM."""
from pathlib import Path
import os
import selectors
import subprocess
import sys
import tempfile
import time


def boot(cmd, packages, check):
    proc = subprocess.Popen(
        cmd + ["boot", "test", "--packages-iso", str(packages)],
        stdout=subprocess.PIPE, stdin=subprocess.PIPE, stderr=subprocess.STDOUT
    )
    deadline = time.monotonic() + 900
    sent = passed = False
    data = b""
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(proc.stdout, selectors.EVENT_READ)
            while time.monotonic() < deadline:
                if not selector.select(5):
                    continue
                chunk = os.read(proc.stdout.fileno(), 8192)
                if not chunk:
                    break
                data = (data + chunk)[-8192:]
                if not sent and b"root@nelroot:~#" in data:
                    # Split the marker so terminal echo cannot satisfy the check.
                    line = check + " && printf 'NELROOT-%s\\n' PASSED; poweroff\n"
                    proc.stdin.write(line.encode())
                    proc.stdin.flush()
                    sent = True
                if b"NELROOT-PASSED" in data:
                    passed = True
        if proc.wait(timeout=30) or not passed:
            raise RuntimeError(data.decode(errors="replace"))
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()


with tempfile.TemporaryDirectory() as directory:
    os.environ["NELROOT_HOME"] = directory
    cmd = [str(Path(sys.argv[1]).resolve()), "env", "debian"]
    iso = Path(directory) / "packages.iso"
    subprocess.run(cmd + ["create", "test"], check=True)
    subprocess.run(cmd + ["disc", str(iso), "hello"], check=True)
    boot(cmd, iso, 'test "$(id -u)" = 0 && test "$(uname -m)" = aarch64 && nelroot-apt --disc hello && hello && touch /root/marker')
    boot(cmd, iso, 'test -f /root/marker && hello')
    print("ARM64 guest root, signed APT install and disk persistence passed")
