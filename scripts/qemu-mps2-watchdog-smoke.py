#!/usr/bin/env python3
"""Verify that the emulated MPS2 watchdog actually resets a stalled guest."""
import argparse
import json
import os
import socket
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image")
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--hang", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="axia-mps2-watchdog-") as directory:
        qmp_path = os.path.join(directory, "qmp.sock")
        log_path = os.path.join(directory, "guest.log")
        with open(log_path, "w+b") as log:
            process = subprocess.Popen(
                [args.qemu, "-M", "mps2-an385", "-nographic", "-S", "-qmp",
                 f"unix:{qmp_path},server=on,wait=off", "-watchdog-action", "reset",
                 "-semihosting-config", "enable=on,target=native", "-kernel", args.image],
                stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                deadline = time.monotonic() + 30
                while not os.path.exists(qmp_path):
                    if process.poll() is not None:
                        raise RuntimeError("QEMU exited before QMP was ready")
                    if time.monotonic() >= deadline:
                        raise TimeoutError("QMP socket not created")
                    time.sleep(0.02)
                with socket.socket(socket.AF_UNIX) as conn:
                    conn.settimeout(10)
                    conn.connect(qmp_path)
                    qmp = conn.makefile("rwb", buffering=0)

                    def message():
                        line = qmp.readline()
                        if not line:
                            raise RuntimeError("QMP disconnected")
                        return json.loads(line)

                    def command(name):
                        qmp.write(json.dumps({"execute": name}).encode() + b"\n")
                        response = message()
                        while "event" in response:
                            if response["event"] in ("WATCHDOG", "RESET"):
                                raise RuntimeError(f"unexpected early event: {response}")
                            response = message()
                        if "return" not in response:
                            raise RuntimeError(f"QMP {name} failed: {response}")

                    if "QMP" not in message():
                        raise RuntimeError("missing QMP greeting")
                    command("qmp_capabilities")
                    command("cont")
                    events = []
                    while "RESET" not in events:
                        item = message()
                        if item.get("event") == "WATCHDOG":
                            if item.get("data", {}).get("action") != "reset":
                                raise AssertionError(item)
                            events.append("WATCHDOG")
                        elif item.get("event") == "RESET":
                            events.append("RESET")
                    if events != ["WATCHDOG", "RESET"]:
                        raise AssertionError(f"unexpected reset events: {events}")

                boot = b"AXIA: MPS2 watchdog boot\n"
                while time.monotonic() < deadline:
                    with open(log_path, "rb") as source:
                        output = source.read()
                    if output.count(boot) >= 2:
                        break
                    if process.poll() is not None:
                        raise RuntimeError(f"QEMU exited after watchdog: {output!r}")
                    time.sleep(0.02)
                else:
                    raise TimeoutError(f"guest did not reboot: {output!r}")
                first = output.split(boot, 2)[1]
                expected = (b"AXIA: MPS2 CPU stalled\n" if args.hang else
                            b"AXIA: MPS2 missing participant detected\n")
                if (first.count(b"AXIA: MPS2 watchdog fed\n") != 8 or expected not in first
                        or b"FAILED" in first):
                    raise AssertionError(f"unexpected guest behavior before reset: {first!r}")
                if args.hang and b"missing participant detected" in first:
                    raise AssertionError("CPU hang did not stop the supervising loop")
                print(f"AXIA: MPS2 {'CPU stall' if args.hang else 'missing participant'}: watchdog reset and reboot OK")
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
