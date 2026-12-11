#!/usr/bin/env python3
"""Verify retained startup history across watchdog and external resets."""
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
    parser.add_argument("--retry-success", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="axia-recovery-") as directory:
        qmp_path = os.path.join(directory, "qmp.sock")
        serial_path = os.path.join(directory, "serial.sock")
        log_path = os.path.join(directory, "guest.log")
        with open(log_path, "w+b") as log:
            process = subprocess.Popen(
                [args.qemu, "-M", "mps2-an385", "-nographic", "-serial",
                 f"unix:{serial_path},server=on,wait=off", "-monitor", "none", "-S", "-qmp",
                 f"unix:{qmp_path},server=on,wait=off", "-watchdog-action", "reset",
                 "-semihosting-config", "enable=on,target=native", "-kernel", args.image],
                stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                deadline = time.monotonic() + 40
                while not (os.path.exists(qmp_path) and os.path.exists(serial_path)):
                    if process.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError("QEMU did not create QMP socket")
                    time.sleep(0.02)
                with socket.socket(socket.AF_UNIX) as conn, socket.socket(socket.AF_UNIX) as serial:
                    conn.settimeout(15)
                    conn.connect(qmp_path)
                    serial.connect(serial_path)
                    qmp = conn.makefile("rwb", buffering=0)
                    events = []

                    def receive():
                        line = qmp.readline()
                        if not line:
                            raise RuntimeError("QMP disconnected")
                        msg = json.loads(line)
                        if "event" in msg:
                            events.append(msg)
                        return msg

                    def command(name):
                        qmp.write(json.dumps({"execute": name}).encode() + b"\n")
                        while True:
                            msg = receive()
                            if "error" in msg:
                                raise RuntimeError(f"QMP {name}: {msg}")
                            if "return" in msg:
                                return msg["return"]

                    def wait_log(marker, count=1):
                        while time.monotonic() < deadline:
                            with open(log_path, "rb") as source:
                                data = source.read()
                            if b"AXIA: MPS2 watchdog FAILED" in data or process.poll() is not None:
                                raise RuntimeError(f"guest failed: {data!r}")
                            if data.count(marker) >= count:
                                return data
                            time.sleep(0.02)
                        raise TimeoutError(f"missing {marker!r}: {data!r}")

                    if "QMP" not in receive():
                        raise RuntimeError("missing QMP greeting")
                    command("qmp_capabilities")
                    command("cont")
                    mode = b"AXIA: MPS2 recovery mode\n"
                    data = wait_log(mode)
                    command("query-status")
                    watchdogs = [event for event in events if event.get("event") == "WATCHDOG"]
                    resets = [event for event in events if event.get("event") == "RESET"]
                    if len(watchdogs) != 2 or len(resets) != 2 or any(
                        event.get("data", {}).get("action") != "reset" for event in watchdogs
                    ):
                        raise AssertionError(f"expected two watchdog resets: {events!r}")
                    boot = b"AXIA: MPS2 watchdog boot\n"
                    if data.count(boot) != 3 or data.count(b"AXIA: MPS2 watchdog fed\n") != 16:
                        raise AssertionError(f"unexpected startup history: {data!r}")
                    # The third boot must remain in minimal mode, even past the
                    # previous watchdog interval, until an external reset.
                    time.sleep(1.5)
                    with open(log_path, "rb") as source:
                        before_reset = source.read()
                    if before_reset.count(boot) != 3:
                        raise AssertionError(f"recovery still reset-looped: {before_reset!r}")
                    command("system_reset")
                    data = wait_log(mode, 2)
                    command("query-status")
                    if data.count(boot) != 4 or data.count(b"AXIA: MPS2 watchdog fed\n") != 16:
                        raise AssertionError(f"recovery did not remain latched: {data!r}")
                    if sum(event.get("event") == "WATCHDOG" for event in events) != 2:
                        raise AssertionError(f"unexpected watchdog in recovery: {events!r}")
                    if sum(event.get("event") == "RESET" for event in events) != 3:
                        raise AssertionError(f"external reset not observed: {events!r}")
                    wait_log(b"AXIA: MPS2 recovery console ready\n", 2)
                    serial.sendall(b"x")
                    data = wait_log(b"AXIA: MPS2 recovery command ignored\n")
                    if data.count(boot) != 4:
                        raise AssertionError(f"unknown command changed recovery: {data!r}")
                    serial.sendall(b"r")
                    wait_log(b"AXIA: MPS2 retry authorized\n")
                    wait_log(b"AXIA: MPS2 retry started\n")
                    if args.retry_success:
                        data = wait_log(b"AXIA: MPS2 retry ready confirmed\n")
                        if data.count(mode) != 2 or data.count(boot) != 5:
                            raise AssertionError(f"successful retry returned to recovery: {data!r}")
                        command("system_reset")
                        data = wait_log(boot, 6)
                        while b"AXIA: MPS2 watchdog fed\n" not in data.rsplit(boot, 1)[1]:
                            if time.monotonic() >= deadline:
                                raise TimeoutError(f"no healthy progress after reset: {data!r}")
                            time.sleep(0.02)
                            with open(log_path, "rb") as source:
                                data = source.read()
                        command("query-status")
                        if data.count(mode) != 2:
                            raise AssertionError(f"confirmed readiness not retained: {data!r}")
                        if sum(event.get("event") == "WATCHDOG" for event in events) != 2:
                            raise AssertionError(f"successful retry reset by watchdog: {events!r}")
                        print("AXIA: MPS2 authorized retry and confirmed readiness OK")
                    else:
                        data = wait_log(mode, 3)
                        command("query-status")
                        if data.count(boot) != 6 or data.count(b"AXIA: MPS2 watchdog fed\n") != 24:
                            raise AssertionError(f"retry was not limited to one attempt: {data!r}")
                        if sum(event.get("event") == "WATCHDOG" for event in events) != 3:
                            raise AssertionError(f"retry did not reset via watchdog: {events!r}")
                        if sum(event.get("event") == "RESET" for event in events) != 5:
                            raise AssertionError(f"unexpected reset count during retry: {events!r}")
                        print("AXIA: MPS2 retained recovery and single authorized retry OK")
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
