#!/usr/bin/env python3
"""Exercise fatal exception reporting in the QEMU-only graphical image."""
import argparse
import os
import re
import socket
import subprocess
import tempfile
import time
from qemu_stack_probe import measure_stacks


def run_probe(image, qemu, command, fault):
    with tempfile.TemporaryDirectory(prefix="axia-fault-") as directory:
        serial = os.path.join(directory, "serial.sock")
        monitor = os.path.join(directory, "monitor.sock")
        log_path = os.path.join(directory, "qemu.log")
        with open(log_path, "w+b") as log:
            process = subprocess.Popen(
                [qemu, "-M", "raspi0", "-display", "none", "-serial",
                 f"unix:{serial},server=on,wait=off", "-monitor",
                 f"unix:{monitor},server=on,wait=off",
                 "-semihosting-config", "enable=on,target=native", "-kernel", image],
                stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                def wait_for(marker, count=1):
                    deadline = time.monotonic() + 30
                    while time.monotonic() < deadline:
                        with open(log_path, "rb") as reader:
                            output = reader.read()
                        if output.count(marker) >= count:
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
                    expected_lr = field(b"exception LR")
                    expected_cpsr = field(b"saved CPSR")
                    expected_status = field(b"data fault status") if command == b"a" else 0
                    expected_address = field(b"data fault address") if command == b"a" else 0
                    conn.sendall(b"3")
                    time.sleep(0.3)
                    with open(log_path, "rb") as reader:
                        after = reader.read()
                    assert process.poll() is None and after == output, after
                    with socket.socket(socket.AF_UNIX) as mon:
                        mon.settimeout(5)
                        mon.connect(monitor)
                        def prompt():
                            data = b""
                            while b"(qemu)" not in data:
                                part = mon.recv(4096)
                                if not part:
                                    raise RuntimeError("monitor disconnected")
                                data += part
                            return data
                        prompt()
                        def monitor_command(command):
                            mon.sendall(command.encode())
                            return prompt()
                        usage = measure_stacks(image, directory, monitor_command, ("system", "irq", "fault"))
                        print("QEMU observed written stack: " + usage)
                        mon.sendall(b"system_reset\n")
                        prompt()
                        expected_line = b"AXIA: retained address=0x%08x\n" % expected_address
                        after_reset = wait_for(expected_line)
                        retained = after_reset.split(b"AXIA: QEMU retained fatal record\n", 1)[1]
                        for label, expected in ((b"kind", 4 if command == b"a" else 1),
                                                (b"LR", expected_lr), (b"CPSR", expected_cpsr),
                                                (b"status", expected_status), (b"address", expected_address)):
                            assert b"AXIA: retained " + label + b"=0x%08x\n" % expected in retained, retained
                        # Reading the diagnostic must not consume the evidence.
                        wait_for(b"AXIA: QEMU raspi0 display ready\n", 2)
                        mon.sendall(b"system_reset\n")
                        prompt()
                        repeated = wait_for(expected_line, 2)
                        assert repeated.count(b"AXIA: QEMU retained fatal record\n") >= 2, repeated
                print(f"QEMU fatal {fault.decode()}: diagnostic, halt and retained record verified")
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


def run_corrupt_record(image, qemu):
    # Initialize only the diagnostic area, independently of the boot history.
    with tempfile.TemporaryDirectory(prefix="axia-corrupt-fault-") as directory:
        log_path = os.path.join(directory, "qemu.log")
        with open(log_path, "w+b") as log:
            process = subprocess.Popen(
                [qemu, "-M", "raspi0", "-display", "none", "-serial", "null",
                 "-monitor", "none", "-device",
                 "loader,addr=0x01fff020,data=0x12345678,data-len=4",
                 "-semihosting-config", "enable=on,target=native", "-kernel", image],
                stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline:
                    with open(log_path, "rb") as reader:
                        output = reader.read()
                    if b"AXIA: QEMU raspi0 display ready\n" in output:
                        assert b"AXIA: QEMU retained fatal record invalid\n" in output, output
                        assert b"AXIA: QEMU retained fatal record\n" not in output, output
                        print("QEMU corrupt retained diagnostic reported without blocking startup")
                        return
                    if process.poll() is not None:
                        raise RuntimeError(f"QEMU exited: {output!r}")
                    time.sleep(0.02)
                raise TimeoutError(f"corrupt record boot timed out: {output!r}")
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
    run_corrupt_record(args.image, args.qemu)


if __name__ == "__main__":
    main()
