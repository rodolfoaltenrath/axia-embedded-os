#!/usr/bin/env python3
"""Test retained startup recovery and visual retry in the QEMU raspi0 panel."""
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
    parser.add_argument("--stall", action="store_true", help="verify a stalled startup is never confirmed")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="axia-panel-recovery-") as directory:
        qmp_path = os.path.join(directory, "qmp.sock")
        monitor_path = os.path.join(directory, "monitor.sock")
        serial_path = os.path.join(directory, "serial.sock")
        log_path = os.path.join(directory, "guest.log")
        image_path = os.path.join(directory, "screen.ppm")
        with open(log_path, "w+b") as log:
            process = subprocess.Popen(
                [args.qemu, "-M", "raspi0", "-display", "none", "-S", "-serial",
                 f"unix:{serial_path},server=on,wait=off", "-monitor",
                 f"unix:{monitor_path},server=on,wait=off", "-qmp",
                 f"unix:{qmp_path},server=on,wait=off", "-semihosting-config",
                 "enable=on,target=native", "-kernel", args.image],
                stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                deadline = time.monotonic() + 60
                while not all(os.path.exists(path) for path in (qmp_path, serial_path, monitor_path)):
                    if process.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError("QEMU sockets unavailable")
                    time.sleep(0.02)
                with socket.socket(socket.AF_UNIX) as qmp_conn, socket.socket(socket.AF_UNIX) as serial, socket.socket(socket.AF_UNIX) as monitor:
                    qmp_conn.settimeout(10)
                    monitor.settimeout(10)
                    qmp_conn.connect(qmp_path)
                    serial.connect(serial_path)
                    monitor.connect(monitor_path)
                    qmp = qmp_conn.makefile("rwb", buffering=0)

                    def receive():
                        line = qmp.readline()
                        if not line:
                            raise RuntimeError("QMP disconnected")
                        return json.loads(line)

                    def command(name):
                        qmp.write(json.dumps({"execute": name}).encode() + b"\n")
                        while True:
                            msg = receive()
                            if "error" in msg:
                                raise RuntimeError(f"QMP error: {msg}")
                            if "return" in msg:
                                return

                    def wait_for(marker, count=1):
                        while time.monotonic() < deadline:
                            with open(log_path, "rb") as source:
                                data = source.read()
                            if b"AXIA: QEMU raspi0 display FAILED" in data or process.poll() is not None:
                                raise RuntimeError(f"guest failed: {data!r}")
                            if data.count(marker) >= count:
                                return data
                            time.sleep(0.02)
                        raise TimeoutError(f"missing {marker!r}: {data!r}")

                    def prompt():
                        data = b""
                        while b"(qemu)" not in data:
                            part = monitor.recv(4096)
                            if not part:
                                raise RuntimeError("monitor disconnected")
                            data += part

                    def pixels():
                        monitor.sendall(f"screendump {image_path}\n".encode())
                        prompt()
                        with open(image_path, "rb") as source:
                            magic, size, maximum, data = source.read().split(b"\n", 3)
                        if magic != b"P6" or size != b"480 272" or maximum != b"255":
                            raise AssertionError("unexpected framebuffer format")
                        return data

                    if "QMP" not in receive():
                        raise RuntimeError("missing QMP greeting")
                    command("qmp_capabilities")
                    prompt()
                    command("cont")
                    recorded = b"AXIA: QEMU startup recorded\n"
                    confirmed = b"AXIA: QEMU startup confirmed\n"
                    recovery = b"AXIA: QEMU recovery ready\n"
                    if args.stall:
                        wait_for(b"AXIA: QEMU raspi0 display ready\n")
                        serial.sendall(b"h")
                        wait_for(b"AXIA: QEMU supervision timer reports suppressed\n")
                        data = wait_for(b"AXIA: QEMU supervision fault\n")
                        if confirmed in data:
                            raise AssertionError(f"stalled startup was confirmed: {data!r}")
                        command("system_reset")
                        wait_for(recorded, 2)
                        command("system_reset")
                        data = wait_for(recovery)
                        if confirmed in data:
                            raise AssertionError(f"startup failure was lost: {data!r}")
                        print("AXIA: QEMU stalled startup remains unconfirmed and enters recovery OK")
                        return
                    wait_for(recorded)
                    command("system_reset")
                    wait_for(recorded, 2)
                    command("system_reset")
                    data = wait_for(recovery)
                    if confirmed in data:
                        raise AssertionError(f"startup confirmed before recovery: {data!r}")
                    # QEMU updates its display surface asynchronously.
                    deadline_pixels = time.monotonic() + 10
                    while True:
                        recovery_frame = pixels()
                        red = recovery_frame[(77 * 480 + 14) * 3:(77 * 480 + 14) * 3 + 3]
                        if red[0] > 150 and red[0] > red[1] * 2:
                            break
                        if time.monotonic() >= deadline_pixels:
                            raise TimeoutError("recovery screen not presented")
                        time.sleep(0.05)
                    serial.sendall(b"x")
                    wait_for(b"AXIA: QEMU recovery command ignored\n")
                    serial.sendall(b"r")
                    retry = b"AXIA: QEMU recovery retry started\n"
                    wait_for(retry)
                    command("system_reset")
                    data = wait_for(recovery, 2)
                    if confirmed in data:
                        raise AssertionError(f"interrupted retry was confirmed: {data!r}")
                    serial.sendall(b"r")
                    wait_for(retry, 2)
                    data = wait_for(confirmed)
                    dashboard_ready = b"AXIA: QEMU raspi0 display ready\n"
                    ready_count = data.count(dashboard_ready)
                    command("system_reset")
                    wait_for(dashboard_ready, ready_count + 1)
                    serial.sendall(b"2")
                    wait_for(b"AXIA: QEMU screen engine\n")
                    deadline_pixels = time.monotonic() + 10
                    while pixels() == recovery_frame:
                        if time.monotonic() >= deadline_pixels:
                            raise TimeoutError("dashboard did not replace recovery screen")
                        time.sleep(0.05)
                    wait_for(confirmed, 2)
                    serial.sendall(b"c")
                    wait_for(b"AXIA: QEMU boot history corrupted by probe\n")
                    command("system_reset")
                    wait_for(recovery, 3)
                    serial.sendall(b"r")
                    unavailable = b"AXIA: QEMU recovery retry unavailable\n"
                    wait_for(unavailable)
                    deadline_pixels = time.monotonic() + 10
                    while True:
                        invalid_frame = pixels()
                        red = invalid_frame[(77 * 480 + 14) * 3:(77 * 480 + 14) * 3 + 3]
                        if invalid_frame != recovery_frame and red[0] > 150 and red[0] > red[1] * 2:
                            break
                        if time.monotonic() >= deadline_pixels:
                            raise TimeoutError("invalid-history screen not presented")
                        time.sleep(0.05)
                    command("system_reset")
                    wait_for(recovery, 4)
                    serial.sendall(b"r")
                    data = wait_for(unavailable, 2)
                    if data.count(retry) != 2:
                        raise AssertionError(f"corrupt history allowed retry: {data!r}")
                    print("AXIA: QEMU dashboard recovery, retries and corrupt-history refusal OK")
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
