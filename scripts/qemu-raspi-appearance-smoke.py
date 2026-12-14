#!/usr/bin/env python3
"""Exercise shared QEMU journal transport with isolated trip and appearance slots."""
import argparse
import importlib.util
import os
import struct
import tempfile
import time
import zlib

spec = importlib.util.spec_from_file_location(
    "persistent_smoke", os.path.join(os.path.dirname(__file__), "qemu-raspi-persistent-smoke.py")
)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


def records(directory, first, magic):
    found = []
    for slot in range(first, first + 2):
        path = os.path.join(directory, f"slot-{slot}.bin")
        try:
            with open(path, "rb") as source:
                data = source.read()
        except FileNotFoundError:
            continue
        if (len(data) == 36 and data[:4] == magic
                and zlib.crc32(data[:32]) == struct.unpack_from("<I", data, 32)[0]):
            found.append((struct.unpack_from("<Q", data, 8)[0], data))
    return found


def wait_for(guest, predicate, description, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if guest.process.poll() is not None or guest.service.error:
            raise RuntimeError(f"guest/service failed: {guest.output()!r}; {guest.service.error}")
        if predicate():
            return
        time.sleep(0.03)
    raise TimeoutError(f"{description}: {guest.output()!r}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image")
    parser.add_argument("--qemu", default="qemu-system-arm")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="axia-shared-journal-") as directory:
        first = module.Guest(args.qemu, args.image, directory, 0, hold_read_slot=2, hold_sync_at=3)
        try:
            if not first.service.read_started.wait(10):
                raise TimeoutError("appearance read did not start")
            first.input.sendall(b"kr")
            first.wait(b"AXIA: QEMU dashboard reset pending")
            first.service.release_read.set()
            first.wait(b"AXIA: QEMU appearance loaded")
            first.wait(b"AXIA: QEMU dashboard reset saved")
            if not first.service.sync_started.wait(10):
                raise TimeoutError("appearance sync did not start")
            first.input.sendall(b"n3")
            first.wait(b"AXIA: QEMU screen trip")
            first.service.release_sync.set()
            wait_for(first, lambda: len(records(directory, 2, b"AXAP")) == 2,
                     "appearance did not become redundant")
            wait_for(first, lambda: len(records(directory, 0, b"AXTR")) == 2,
                     "trip reset did not become redundant")
            wait_for(first, lambda: max(records(directory, 2, b"AXAP"))[1][5] == 3,
                     "choice during sync was overwritten")
        finally:
            first.close()

        second = module.Guest(args.qemu, args.image, directory, 1)
        try:
            second.wait(b"AXIA: QEMU appearance loaded")
            second.wait(b"AXIA: QEMU appearance high contrast")
            second.wait(b"AXIA: QEMU appearance night")
        finally:
            second.close()

        # Corrupt the older record and verify automatic repair without changing trip.
        trip_before = [item[1] for item in records(directory, 0, b"AXTR")]
        with open(os.path.join(directory, "slot-2.bin"), "r+b") as slot:
            slot.seek(12)
            value = slot.read(1)
            slot.seek(12)
            slot.write(bytes([value[0] ^ 1]))
            slot.flush()
            os.fsync(slot.fileno())
        third = module.Guest(args.qemu, args.image, directory, 2)
        try:
            third.wait(b"AXIA: QEMU appearance loaded")
            third.wait(b"AXIA: QEMU appearance night")
            third.wait(b"AXIA: QEMU appearance high contrast")
            third.wait(b"AXIA: QEMU appearance saved")
            wait_for(third, lambda: len(records(directory, 2, b"AXAP")) == 2,
                     "appearance redundancy not repaired")
            if [item[1] for item in records(directory, 0, b"AXTR")] != trip_before:
                raise AssertionError("appearance repair changed trip slots")
            if max(records(directory, 2, b"AXAP"))[1][5] != 3:
                raise AssertionError("repair changed appearance")
        finally:
            third.close()

        stalled = module.Guest(args.qemu, args.image, directory, 3, hold_read_slot=2)
        try:
            if not stalled.service.read_started.wait(10):
                raise TimeoutError("appearance read did not start")
            stalled.wait(b"AXIA: QEMU appearance storage unavailable", timeout=8)
            stalled.service.release_read.set()
            stalled.input.sendall(b"3")
            stalled.wait(b"AXIA: QEMU screen trip")
            if stalled.output().count(b"AXIA: QEMU appearance loaded"):
                raise AssertionError("late response restored timed-out appearance")
        finally:
            stalled.close()
    print("AXIA: shared trip and appearance storage OK")


if __name__ == "__main__":
    main()
