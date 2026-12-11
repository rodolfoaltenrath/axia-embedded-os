#!/usr/bin/env python3
"""Exercise fatal exception reporting in the QEMU-only graphical image."""
import argparse
import os
import re
import socket
import subprocess
import tempfile
import time


def run_probe(image, qemu, command, fault):
    with tempfile.TemporaryDirectory(prefix="axia-fault-") as directory:
        serial = os.path.join(directory, "serial.sock")
        log_path = os.path.join(directory, "qemu.log")
        with open(log_path, "w+b") as log:
            process = subprocess.Popen(
                [qemu, "-M", "raspi0", "-display", "none", "-serial",
                 f"unix:{serial},server=on,wait=off", "-monitor", "none",
                 "-semihosting-config", "enable=on,target=native", "-kernel", image],
                stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                def wait_for(marker):
                    deadline = time.monotonic() + 30
                    while time.monotonic() < deadline:
                        with open(log_path, "rb") as reader:
                            output = reader.read()
                        if marker in output:
                            return output
                        if process.poll() is not None:
                            raise RuntimeError(f"QEMU exited: {output!r}")
                        time.sleep(0.02)
                    raise TimeoutError(f"missing {marker!r}: {output!r}")

                wait_for(b"AXIA: QEMU raspi0 display ready")
                with socket.socket(socket.AF_UNIX) as conn:
                    conn.connect(serial)
                    conn.sendall(command)
                    output = wait_for(b"AXIA: QEMU halted\n")
                    assert b"AXIA: QEMU fatal " + fault + b"\n" in output, output

                    def field(name):
                        match = re.search(re.escape(name) + rb"=0x([0-9a-f]{8})\n", output)
                        if not match:
                            raise AssertionError(f"missing {name!r}: {output!r}")
                        return int(match.group(1), 16)

                    assert field(b"expected LR") == field(b"exception LR"), output
                    # The instruction ran in ARM supervisor mode.
                    assert field(b"saved CPSR") & 0x3f == 0x13, output
                    if command == b"a":
                        assert field(b"expected fault address") == field(b"data fault address"), output
                        assert field(b"data fault status") & 15 == 1, output
                    conn.sendall(b"3")
                    time.sleep(0.3)
                    with open(log_path, "rb") as reader:
                        after = reader.read()
                    assert process.poll() is None and after == output, after
                print(f"QEMU fatal {fault.decode()}: diagnostic and halt verified")
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image")
    parser.add_argument("--qemu", default="qemu-system-arm")
    args = parser.parse_args()
    run_probe(args.image, args.qemu, b"e", b"undefined instruction")
    run_probe(args.image, args.qemu, b"a", b"data abort")


if __name__ == "__main__":
    main()
