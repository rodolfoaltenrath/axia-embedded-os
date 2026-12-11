#!/usr/bin/env python3
"""Repeat dashboard activity for a configurable duration on QEMU raspi0.

This is a bounded-memory test of the probe image, not a real-time benchmark.
"""
import argparse
import collections
import os
import socket
import subprocess
import tempfile
import threading
import time

TRACKED = {f"AXIA: QEMU {message}\n".encode() for message in (
    "raspi0 display ready", "live telemetry enabled", "startup confirmed",
    "telemetry update", "supervision permit", "screen home", "screen engine",
    "screen trip", "speed source backup", "speed source unavailable",
    "speed source primary", "trip reset", "telemetry paused", "telemetry resumed",
)}


class GuestLog:
    """Consume output continuously without retaining the whole soak log."""
    def __init__(self, process):
        self.process = process
        self.counts = collections.Counter()
        self.recent = collections.deque(maxlen=40)
        self.error = None
        self.condition = threading.Condition()
        self.thread = threading.Thread(target=self.read, daemon=True)
        self.thread.start()

    def read(self):
        for line in self.process.stdout:
            with self.condition:
                self.recent.append(line)
                if line in TRACKED:
                    self.counts[line] += 1
                if line == b"AXIA: QEMU raspi0 display ready\n" and self.counts[line] > 1:
                    self.error = b"unexpected guest reboot"
                if any(text in line for text in (b"display FAILED", b"QEMU fatal ",
                                                  b"UART input lost", b"supervision fault",
                                                  b"recovery ready")):
                    self.error = line
                self.condition.notify_all()
        with self.condition:
            self.condition.notify_all()

    def count(self, marker):
        with self.condition:
            return self.counts[marker]

    def check(self):
        if self.error or self.process.poll() is not None:
            raise RuntimeError(f"guest failed: {self.error!r}; recent={list(self.recent)!r}")

    def wait(self, marker, after=0, timeout=15):
        deadline = time.monotonic() + timeout
        with self.condition:
            while self.counts[marker] <= after:
                self.check()
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError(f"missing {marker!r}; recent={list(self.recent)!r}")
                self.condition.wait(min(remaining, 0.2))
            self.check()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image")
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--duration", type=int, default=60, help="minimum active test time in seconds")
    args = parser.parse_args()
    if args.duration < 15:
        parser.error("--duration must be at least 15 seconds")
    with tempfile.TemporaryDirectory(prefix="axia-soak-") as directory:
        monitor_path = os.path.join(directory, "monitor.sock")
        serial_path = os.path.join(directory, "serial.sock")
        capture_path = os.path.join(directory, "screen.ppm")
        launched = time.monotonic()
        process = subprocess.Popen(
            [args.qemu, "-M", "raspi0", "-display", "none", "-serial",
             f"unix:{serial_path},server=on,wait=off", "-monitor",
             f"unix:{monitor_path},server=on,wait=off", "-semihosting-config",
             "enable=on,target=native", "-kernel", args.image],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, bufsize=0,
        )
        log = GuestLog(process)
        try:
            log.wait(b"AXIA: QEMU raspi0 display ready\n", timeout=30)
            boot_elapsed = time.monotonic() - launched
            with socket.socket(socket.AF_UNIX) as serial, socket.socket(socket.AF_UNIX) as monitor:
                serial.settimeout(5)
                monitor.settimeout(5)
                serial.connect(serial_path)
                monitor.connect(monitor_path)

                def prompt():
                    data = b""
                    while b"(qemu)" not in data:
                        chunk = monitor.recv(4096)
                        if not chunk:
                            raise RuntimeError("QEMU monitor disconnected")
                        data += chunk

                def pixels():
                    monitor.sendall(f"screendump {capture_path}\n".encode())
                    prompt()
                    with open(capture_path, "rb") as source:
                        magic, dimensions, maximum, data = source.read().split(b"\n", 3)
                    if magic != b"P6" or dimensions != b"480 272" or maximum != b"255" or len(data) != 480 * 272 * 3:
                        raise RuntimeError("invalid framebuffer capture")
                    return data

                def region(frame, x0, y0, x1, y1):
                    return b"".join(frame[(y * 480 + x0) * 3:(y * 480 + x1) * 3] for y in range(y0, y1))

                def label(frame):
                    # Static titles do not include telemetry values or clock.
                    return region(frame, 15, 84, 160, 101)

                def wait_label(expected, equal=True):
                    deadline = time.monotonic() + 10
                    while time.monotonic() < deadline:
                        log.check()
                        frame = pixels()
                        if (label(frame) == expected) == equal:
                            return frame
                        time.sleep(0.04)
                    raise TimeoutError("display did not show the expected static screen title")

                samples = 0
                latency_total = 0.0
                latency_max = 0.0

                def send(key, marker):
                    nonlocal samples, latency_total, latency_max
                    before = log.count(marker)
                    start = time.monotonic()
                    serial.sendall(key)
                    log.wait(marker, before)
                    elapsed = time.monotonic() - start
                    samples += 1
                    latency_total += elapsed
                    latency_max = max(latency_max, elapsed)

                prompt()
                send(b"l", b"AXIA: QEMU live telemetry enabled\n")
                log.wait(b"AXIA: QEMU startup confirmed\n")
                tick = b"AXIA: QEMU telemetry update\n"
                log.wait(tick, log.count(tick))
                first = pixels()
                home = label(first)
                send(b"2", b"AXIA: QEMU screen engine\n")
                engine = label(wait_label(home, equal=False))
                send(b"3", b"AXIA: QEMU screen trip\n")
                trip_frame = wait_label(engine, equal=False)
                trip = label(trip_frame)
                if len({home, engine, trip}) != 3:
                    raise AssertionError("screen labels are not distinct")
                send(b"1", b"AXIA: QEMU screen home\n")
                first = wait_label(home)
                first_speed = region(first, 14, 102, 192, 185)
                log.wait(tick, log.count(tick) + 1)
                deadline = time.monotonic() + 10
                while region(pixels(), 14, 102, 192, 185) == first_speed:
                    if time.monotonic() >= deadline:
                        raise TimeoutError("live speed did not visibly update")
                    log.check()
                    time.sleep(0.05)

                # Capture an unavailable-speed reference by allowing the
                # source's own freshness timeout to elapse, then recover.
                valid_speed = region(pixels(), 14, 102, 192, 185)
                send(b"s", b"AXIA: QEMU telemetry paused\n")
                expiry = time.monotonic() + 7
                while time.monotonic() < expiry:
                    log.check()
                    time.sleep(0.1)
                stale_speed = region(pixels(), 14, 102, 192, 185)
                if stale_speed == valid_speed:
                    raise AssertionError("speed did not visibly expire")
                send(b"s", b"AXIA: QEMU telemetry resumed\n")
                log.wait(tick, log.count(tick))
                deadline = time.monotonic() + 10
                while region(pixels(), 14, 102, 192, 185) == stale_speed:
                    log.check()
                    if time.monotonic() >= deadline:
                        raise TimeoutError("speed did not recover after timeout")
                    time.sleep(0.05)

                start = time.monotonic()
                cycles = 0
                permit = b"AXIA: QEMU supervision permit\n"
                tick_start = log.count(tick)
                permit_start = log.count(permit)
                next_progress = start + 60
                while time.monotonic() - start < args.duration or cycles == 0:
                    tick_before = log.count(tick)
                    permit_before = log.count(permit)
                    speed_before = region(wait_label(home), 14, 102, 192, 185)
                    send(b"xxxxxxx2", b"AXIA: QEMU screen engine\n")
                    wait_label(engine)
                    send(b"3", b"AXIA: QEMU screen trip\n")
                    wait_label(trip)
                    send(b"1", b"AXIA: QEMU screen home\n")
                    wait_label(home)
                    send(b"n", b"AXIA: QEMU screen home\n")
                    wait_label(home, equal=False)
                    send(b"n", b"AXIA: QEMU screen home\n")
                    wait_label(home)
                    send(b"f", b"AXIA: QEMU speed source backup\n")
                    send(b"b", b"AXIA: QEMU speed source unavailable\n")
                    send(b"b", b"AXIA: QEMU speed source backup\n")
                    send(b"f", b"AXIA: QEMU speed source primary\n")
                    send(b"i", b"AXIA: QEMU speed source backup\n")
                    send(b"b", b"AXIA: QEMU speed source unavailable\n")
                    send(b"b", b"AXIA: QEMU speed source backup\n")
                    send(b"i", b"AXIA: QEMU speed source primary\n")
                    send(b"r", b"AXIA: QEMU trip reset\n")
                    log.wait(tick, tick_before)
                    log.wait(permit, permit_before)
                    # After the source has recovered, require a new update and
                    # visible speed change; repeating only logs is not enough.
                    log.wait(tick, log.count(tick))
                    speed_deadline = time.monotonic() + 10
                    while True:
                        speed_after = region(pixels(), 14, 102, 192, 185)
                        if speed_after != speed_before and speed_after != stale_speed:
                            break
                        log.check()
                        if time.monotonic() >= speed_deadline:
                            raise TimeoutError("speed stopped changing during soak")
                        time.sleep(0.05)
                    cycles += 1
                    if time.monotonic() >= next_progress:
                        print(f"AXIA: QEMU soak running: {time.monotonic() - start:.0f}s, {cycles} cycles", flush=True)
                        next_progress = time.monotonic() + 60
                log.check()
                elapsed = time.monotonic() - start
                print(f"AXIA: QEMU soak OK: {elapsed:.1f}s, {cycles} cycles, {samples} confirmed commands, "
                      f"{log.count(tick) - tick_start} telemetry updates, {log.count(permit) - permit_start} permits, "
                      f"mean {latency_total / samples * 1000:.1f}ms, max {latency_max * 1000:.1f}ms, "
                      f"host-observed startup {boot_elapsed * 1000:.1f}ms")
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            log.thread.join(timeout=5)
            process.stdout.close()


if __name__ == "__main__":
    main()
