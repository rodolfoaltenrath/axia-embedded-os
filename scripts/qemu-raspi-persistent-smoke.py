#!/usr/bin/env python3
"""Test the QEMU dashboard with a host-backed checkpoint service."""
import argparse
import os
import shutil
import socket
import struct
import subprocess
import tempfile
import threading
import time
import zlib

SIZE = 36


def read_exact(conn, size):
    result = bytearray()
    while len(result) < size:
        part = conn.recv(size - len(result))
        if not part:
            raise EOFError("conexão de armazenamento encerrada")
        result.extend(part)
    return bytes(result)


def sync_directory(directory):
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


class StoreService:
    def __init__(self, conn, directory, fail_first_sync=False, hold_first_sync=False, hold_first_read=False, fail_sync_at=None, hold_sync_at=None, hold_read_slot=None):
        self.conn = conn
        self.directory = directory
        self.fail_first_sync = fail_first_sync
        self.fail_sync_at = fail_sync_at
        self.hold_first_sync = hold_first_sync
        self.hold_sync_at = hold_sync_at
        self.sync_started = threading.Event()
        self.release_sync = threading.Event()
        self.hold_first_read = hold_first_read
        self.hold_read_slot = hold_read_slot
        self.read_started = threading.Event()
        self.release_read = threading.Event()
        self.pending = None
        self.dirty = set()
        self.synced = []
        self.stats = {b"R": 0, b"W": 0, b"S": 0}
        self.stopping = threading.Event()
        self.error = None
        self.thread = threading.Thread(target=self.run, daemon=True)

    def path(self, slot):
        if slot > 3:
            raise ValueError("slot inválido")
        return os.path.join(self.directory, f"slot-{slot}.bin")

    def run(self):
        self.conn.settimeout(1)
        try:
            while not self.stopping.is_set():
                try:
                    op = self.conn.recv(1)
                except socket.timeout:
                    continue
                if not op:
                    break
                if op not in self.stats:
                    raise ValueError(f"operação desconhecida: {op!r}")
                self.stats[op] += 1
                if op == b"R":
                    if self.pending is not None:
                        raise ValueError("leitura entre gravação e sincronização")
                    slot = read_exact(self.conn, 1)[0]
                    try:
                        with open(self.path(slot), "rb") as source:
                            data = source.read(SIZE + 1)
                        if len(data) != SIZE or data == b"\xff" * SIZE:
                            data = bytes(SIZE)
                    except FileNotFoundError:
                        data = b"\xff" * SIZE
                    if self.hold_first_read or slot == self.hold_read_slot:
                        self.hold_first_read = False
                        self.hold_read_slot = None
                        self.read_started.set()
                        if not self.release_read.wait(timeout=6):
                            raise TimeoutError("teste não liberou a leitura")
                    self.conn.sendall(b"\x00" + data)
                elif op == b"W":
                    slot = read_exact(self.conn, 1)[0]
                    data = read_exact(self.conn, SIZE)
                    if self.pending is not None:
                        raise ValueError("gravação anterior não sincronizada")
                    path = self.path(slot)
                    self.pending = open(path, "wb")
                    self.dirty.add(path)
                    if self.pending.write(data) != SIZE:
                        raise OSError("gravação incompleta")
                    self.pending.flush()
                    self.conn.sendall(b"\x00")
                else:
                    if self.pending is None:
                        raise ValueError("sincronização sem gravação")
                    self.pending.close()
                    self.pending = None
                    if self.hold_first_sync or self.stats[b"S"] == self.hold_sync_at:
                        self.hold_first_sync = False
                        self.hold_sync_at = None
                        self.sync_started.set()
                        if not self.release_sync.wait(timeout=6):
                            raise TimeoutError("teste não liberou a sincronização")
                    if self.fail_first_sync or self.stats[b"S"] == self.fail_sync_at:
                        self.fail_first_sync = False
                        self.conn.sendall(b"\x01")
                        continue
                    # A prior failed sync may have left another dirty slot.
                    # A successful sync covers every preceding write, not only
                    # the most recent slot.
                    paths = sorted(self.dirty)
                    for path in paths:
                        with open(path, "r+b") as item:
                            os.fsync(item.fileno())
                    sync_directory(self.directory)
                    self.synced.append(tuple(paths))
                    self.dirty.clear()
                    self.conn.sendall(b"\x00")
        except (OSError, EOFError, ValueError) as error:
            if not self.stopping.is_set():
                self.error = error
        finally:
            if self.pending is not None:
                self.pending.close()
                self.pending = None

    def close(self):
        self.stopping.set()
        self.release_sync.set()
        self.release_read.set()
        try:
            self.conn.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.conn.close()
        self.thread.join(timeout=5)
        if self.thread.is_alive():
            raise RuntimeError("serviço de armazenamento não terminou")
        if self.error:
            raise RuntimeError(f"serviço de armazenamento falhou: {self.error}")


def connect(path, process):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError("QEMU encerrou antes da conexão")
        conn = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            conn.connect(path)
            return conn
        except (FileNotFoundError, ConnectionRefusedError):
            conn.close()
            time.sleep(0.02)
    raise TimeoutError("socket QEMU não ficou disponível")


class Guest:
    def __init__(self, qemu, image, directory, phase, fail_first_sync=False, hold_first_sync=False, hold_first_read=False, fail_sync_at=None, hold_sync_at=None, hold_read_slot=None):
        serial = os.path.join(directory, f"input-{phase}.sock")
        storage = os.path.join(directory, f"storage-{phase}.sock")
        monitor = os.path.join(directory, f"monitor-{phase}.sock")
        self.capture = os.path.join(directory, f"status-{phase}.ppm")
        self.log_path = os.path.join(directory, f"display-{phase}.log")
        self.log = open(self.log_path, "w+b")
        self.process = subprocess.Popen(
            [qemu, "-M", "raspi0", "-display", "none", "-monitor", f"unix:{monitor},server=on,wait=off",
             "-serial", f"unix:{serial},server=on,wait=off",
             "-serial", f"unix:{storage},server=on,wait=on",
             "-semihosting-config", "enable=on,target=native", "-kernel", image],
            stdout=self.log, stderr=subprocess.STDOUT,
        )
        self.service = None
        self.input = None
        self.monitor = None
        try:
            store_conn = connect(storage, self.process)
            self.service = StoreService(store_conn, directory, fail_first_sync, hold_first_sync, hold_first_read, fail_sync_at, hold_sync_at, hold_read_slot)
            self.service.thread.start()
            self.wait(b"AXIA: QEMU raspi0 display ready")
            self.input = connect(serial, self.process)
            self.monitor = connect(monitor, self.process)
            self.monitor.settimeout(5)
            self.monitor_prompt()
        except BaseException:
            self.close()
            raise

    def output(self):
        with open(self.log_path, "rb") as source:
            return source.read()

    def monitor_prompt(self):
        data = b""
        while b"(qemu)" not in data:
            chunk = self.monitor.recv(4096)
            if not chunk:
                raise RuntimeError("monitor desconectado")
            data += chunk

    def wait_status(self, red, timeout=10):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.monitor.sendall(f"screendump {self.capture}\n".encode())
            self.monitor_prompt()
            with open(self.capture, "rb") as picture:
                magic, size, maximum, pixels = picture.read().split(b"\n", 3)
            if (magic, size, maximum) != (b"P6", b"480 272", b"255"):
                raise RuntimeError("framebuffer inesperado")
            offset = (214 * 480 + 16) * 3
            r, g, b = pixels[offset:offset + 3]
            matches = r > g * 1.5 and r > b * 1.5 if red else g > r and g > b
            if matches:
                return
            time.sleep(0.1)
        raise TimeoutError("indicador de armazenamento não mudou de cor")

    def wait(self, marker, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            output = self.output()
            if self.process.poll() is not None or b"display FAILED" in output:
                raise RuntimeError(f"QEMU falhou: {output!r}")
            if self.service and self.service.error:
                raise RuntimeError(f"serviço falhou: {self.service.error}")
            if marker in output:
                return
            time.sleep(0.03)
        raise TimeoutError(f"mensagem ausente: {marker!r}; log={self.output()!r}")

    def close(self):
        if self.input is not None:
            self.input.close()
        if self.monitor is not None:
            self.monitor.close()
        if self.service is not None:
            self.service.stopping.set()
            self.service.release_read.set()
            self.service.release_sync.set()
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        if self.service is not None:
            self.service.close()
        self.log.close()


def slot_records(directory):
    records = []
    for slot in range(2):
        path = os.path.join(directory, f"slot-{slot}.bin")
        if not os.path.exists(path):
            continue
        with open(path, "rb") as source:
            data = source.read()
        if len(data) != SIZE or data[:4] != b"AXTR" or data[4] != 2:
            continue
        if zlib.crc32(data[:32]) != struct.unpack_from("<I", data, 32)[0]:
            continue
        records.append((struct.unpack_from("<Q", data, 8)[0], data, path))
    return records


def latest(directory):
    records = slot_records(directory)
    if not records:
        raise RuntimeError("nenhum checkpoint válido")
    generation, data, _ = max(records, key=lambda item: item[0])
    return generation, data


def assert_reset_copies(directory):
    records = slot_records(directory)
    if len(records) != 2 or records[0][0] == records[1][0]:
        raise RuntimeError("reset não possui dois checkpoints válidos")
    for _, data, _ in records:
        if (data[5] != 6 or data[6] != 0
                or struct.unpack_from("<Q", data, 16)[0]
                or struct.unpack_from("<Q", data, 24)[0]):
            raise RuntimeError("um slot ainda contém a viagem anterior")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image")
    parser.add_argument("--qemu", default="qemu-system-arm")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="axia-dashboard-store-") as directory:
        first = Guest(args.qemu, args.image, directory, 0, fail_first_sync=True, hold_first_sync=True)
        try:
            first.wait(b"AXIA: QEMU dashboard checkpoint empty")
            if not first.service.sync_started.wait(timeout=15):
                raise TimeoutError("sincronização não foi iniciada")
            first.input.sendall(b"v")
            first.wait(b"AXIA: QEMU viewport inset", timeout=1.5)
            first.input.sendall(b"v")
            first.wait(b"AXIA: QEMU viewport full", timeout=1.5)
            first.input.sendall(b"3")
            first.wait(b"AXIA: QEMU screen trip", timeout=1.5)
            first.input.sendall(b"r")
            first.wait(b"AXIA: QEMU dashboard reset pending", timeout=1.5)
            first.wait_status(red=True)
            first.service.release_sync.set()
            first.wait(b"AXIA: QEMU dashboard checkpoint failed", timeout=5)
            first.wait(b"AXIA: QEMU dashboard reset saved", timeout=15)
            assert_reset_copies(directory)
            first.wait(b"AXIA: QEMU dashboard storage recovered")
            first.wait_status(red=False)
            first.wait(b"AXIA: QEMU dashboard checkpoint saved", timeout=15)
            _, data = latest(directory)
            if not data[5] & 1 or struct.unpack_from("<Q", data, 24)[0] == 0:
                raise RuntimeError("checkpoint não contém viagem acumulada")
            expected = {os.path.join(directory, "slot-0.bin"), os.path.join(directory, "slot-1.bin")}
            if not any(set(group) == expected for group in first.service.synced):
                raise RuntimeError("sync não incluiu a escrita incerta anterior")
        finally:
            first.close()

        startup_dir = os.path.join(directory, "startup-reset")
        os.mkdir(startup_dir)
        for slot in range(2):
            shutil.copyfile(os.path.join(directory, f"slot-{slot}.bin"), os.path.join(startup_dir, f"slot-{slot}.bin"))
        startup = Guest(args.qemu, args.image, startup_dir, 6, hold_first_read=True)
        try:
            if not startup.service.read_started.wait(timeout=5):
                raise TimeoutError("leitura inicial não começou")
            startup.input.sendall(b"2")
            startup.wait(b"AXIA: QEMU screen engine", timeout=1.5)
            startup.input.sendall(b"r")
            startup.wait(b"AXIA: QEMU dashboard reset pending", timeout=1.5)
            if startup.service.stats[b"W"] or startup.service.stats[b"S"]:
                raise RuntimeError("gravação começou antes da leitura inicial")
            startup.service.release_read.set()
            startup.wait(b"AXIA: QEMU dashboard checkpoint restored")
            startup.wait(b"AXIA: QEMU dashboard restore superseded by reset")
            startup.wait(b"AXIA: QEMU dashboard reset saved")
            assert_reset_copies(startup_dir)
        finally:
            startup.close()

        interrupted_dir = os.path.join(directory, "interrupted-reset")
        os.mkdir(interrupted_dir)
        for slot in range(2):
            shutil.copyfile(os.path.join(directory, f"slot-{slot}.bin"), os.path.join(interrupted_dir, f"slot-{slot}.bin"))
        interrupted = Guest(args.qemu, args.image, interrupted_dir, 8, hold_sync_at=2)
        try:
            interrupted.wait(b"AXIA: QEMU dashboard checkpoint restored")
            interrupted.input.sendall(b"s")
            interrupted.wait(b"AXIA: QEMU telemetry paused")
            interrupted.input.sendall(b"r")
            interrupted.wait(b"AXIA: QEMU dashboard reset pending")
            if not interrupted.service.sync_started.wait(timeout=10):
                raise TimeoutError("segunda sincronização do reset não começou")
            if b"AXIA: QEMU dashboard reset saved" in interrupted.output():
                raise RuntimeError("reset confirmado antes da segunda sincronização")
            if len(interrupted.service.synced) != 1 or len(interrupted.service.dirty) != 1:
                raise RuntimeError("esperava uma cópia sincronizada e outra pendente")
            first_slot = set(interrupted.service.synced[0])
            second_slot = set(interrupted.service.dirty)
            if len(first_slot) != 1 or first_slot == second_slot:
                raise RuntimeError("reset não alternou os slots")
            interrupted_path = next(iter(second_slot))
            # Stop the guest while the host is still withholding the reply.
            # Cleanup later releases the host thread before corrupting the slot.
            interrupted.process.terminate()
            interrupted.process.wait(timeout=5)
            if b"AXIA: QEMU dashboard reset saved" in interrupted.output():
                raise RuntimeError("reset foi confirmado antes da interrupção")
        finally:
            interrupted.close()

        # Model damage to the second slot after interruption. The host files
        # do not simulate a real power failure or the physical device's medium.
        with open(interrupted_path, "wb") as target:
            target.write(bytes(SIZE))
            target.flush()
            os.fsync(target.fileno())
        sync_directory(interrupted_dir)
        resumed = Guest(args.qemu, args.image, interrupted_dir, 9)
        try:
            resumed.wait(b"AXIA: QEMU dashboard restored reset")
            resumed.wait(b"AXIA: QEMU dashboard checkpoint degraded")
            if b"AXIA: QEMU dashboard continuity unknown" in resumed.output():
                raise RuntimeError("a viagem anterior reapareceu após a primeira cópia sincronizada")
        finally:
            resumed.close()

        early_dir = os.path.join(directory, "reset-before-first-sync")
        os.mkdir(early_dir)
        for slot in range(2):
            shutil.copyfile(os.path.join(directory, f"slot-{slot}.bin"), os.path.join(early_dir, f"slot-{slot}.bin"))
        early = Guest(args.qemu, args.image, early_dir, 10, hold_first_sync=True)
        try:
            early.wait(b"AXIA: QEMU dashboard continuity unknown")
            early.input.sendall(b"s")
            early.wait(b"AXIA: QEMU telemetry paused")
            early.input.sendall(b"r")
            early.wait(b"AXIA: QEMU dashboard reset pending")
            if not early.service.sync_started.wait(timeout=10):
                raise TimeoutError("primeira sincronização do reset não começou")
            if early.service.synced or len(early.service.dirty) != 1:
                raise RuntimeError("primeira cópia não deveria estar sincronizada")
            early_path = next(iter(early.service.dirty))
            early.process.terminate()
            early.process.wait(timeout=5)
            if b"AXIA: QEMU dashboard reset saved" in early.output():
                raise RuntimeError("reset foi confirmado antes da primeira sincronização")
        finally:
            early.close()
        with open(early_path, "wb") as target:
            target.write(bytes(SIZE))
            target.flush()
            os.fsync(target.fileno())
        sync_directory(early_dir)
        early_resume = Guest(args.qemu, args.image, early_dir, 11)
        try:
            early_resume.wait(b"AXIA: QEMU dashboard continuity unknown")
            early_resume.wait(b"AXIA: QEMU dashboard checkpoint degraded")
            if b"AXIA: QEMU dashboard restored reset" in early_resume.output():
                raise RuntimeError("o teste esperava recuperar a viagem anterior")
        finally:
            early_resume.close()

        second = Guest(args.qemu, args.image, directory, 1, fail_sync_at=2, hold_first_sync=True)
        try:
            second.wait(b"AXIA: QEMU dashboard checkpoint restored")
            second.wait(b"AXIA: QEMU dashboard continuity unknown")
            second.input.sendall(b"3")
            second.wait(b"AXIA: QEMU screen trip")
            second.input.sendall(b"r")
            if not second.service.sync_started.wait(timeout=10):
                raise TimeoutError("primeira cópia do reset não começou")
            second.input.sendall(b"r")
            deadline = time.monotonic() + 1.5
            while time.monotonic() < deadline:
                if second.output().count(b"AXIA: QEMU dashboard reset pending") >= 2:
                    break
                time.sleep(0.03)
            else:
                raise TimeoutError("segundo reset não foi aceito durante a gravação")
            second.service.release_sync.set()
            second.wait(b"AXIA: QEMU dashboard checkpoint failed")
            if b"AXIA: QEMU dashboard reset saved" in second.output():
                raise RuntimeError("reset foi confirmado antes da segunda sincronização")
            second.wait(b"AXIA: QEMU dashboard reset saved", timeout=15)
            assert_reset_copies(directory)
        finally:
            second.close()

        for broken in range(2):
            reset_dir = os.path.join(directory, f"reset-corruption-{broken}")
            os.mkdir(reset_dir)
            for slot in range(2):
                shutil.copyfile(os.path.join(directory, f"slot-{slot}.bin"), os.path.join(reset_dir, f"slot-{slot}.bin"))
            with open(os.path.join(reset_dir, f"slot-{broken}.bin"), "wb") as target:
                target.write(bytes(SIZE))
                target.flush()
                os.fsync(target.fileno())
            sync_directory(reset_dir)
            third = Guest(args.qemu, args.image, reset_dir, 2 + broken)
            try:
                third.wait(b"AXIA: QEMU dashboard restored reset")
                third.wait(b"AXIA: QEMU dashboard checkpoint degraded")
                if b"AXIA: QEMU dashboard continuity unknown" in third.output():
                    raise RuntimeError("checkpoint reiniciado não deveria conter viagem ativa")
            finally:
                third.close()

        records = slot_records(directory)
        if len(records) != 2:
            raise RuntimeError("os dois slots deveriam estar válidos")
        oldest = min(records, key=lambda item: item[0])[2]
        with open(oldest, "wb") as target:
            target.write(bytes(SIZE))
            target.flush()
            os.fsync(target.fileno())
        sync_directory(directory)
        degraded = Guest(args.qemu, args.image, directory, 3)
        try:
            degraded.wait(b"AXIA: QEMU dashboard checkpoint degraded")
            degraded.wait(b"AXIA: QEMU dashboard checkpoint saved", timeout=15)
            degraded.wait(b"AXIA: QEMU dashboard storage recovered")
            if len(slot_records(directory)) != 2:
                raise RuntimeError("o slot corrompido não foi reparado")
        finally:
            degraded.close()

        paths = [os.path.join(directory, f"slot-{slot}.bin") for slot in range(2)]
        for path in paths:
            with open(path, "wb") as target:
                target.write(bytes(SIZE))
                target.flush()
                os.fsync(target.fileno())
        sync_directory(directory)
        fourth = Guest(args.qemu, args.image, directory, 4)
        try:
            fourth.wait(b"AXIA: QEMU dashboard checkpoint unavailable")
            fourth.input.sendall(b"r")
            fourth.wait(b"AXIA: QEMU trip reset")
            # Exceed a checkpoint period to ensure the disabled backend is not
            # silently rewritten after an untrusted startup load.
            time.sleep(6)
            if fourth.process.poll() is not None or b"display FAILED" in fourth.output():
                raise RuntimeError("painel falhou após erro de leitura")
            if fourth.service.stats[b"W"] or fourth.service.stats[b"S"]:
                raise RuntimeError("armazenamento corrompido foi sobrescrito")
            for path in paths:
                with open(path, "rb") as source:
                    if source.read() != bytes(SIZE):
                        raise RuntimeError("evidência de corrupção foi alterada")
        finally:
            fourth.close()
        timeout_dir = os.path.join(directory, "timeout-case")
        os.mkdir(timeout_dir)
        stalled = Guest(args.qemu, args.image, timeout_dir, 5, hold_first_sync=True)
        try:
            if not stalled.service.sync_started.wait(timeout=15):
                raise TimeoutError("sincronização para teste de timeout não começou")
            stalled.input.sendall(b"2")
            stalled.wait(b"AXIA: QEMU screen engine", timeout=1.5)
            stalled.wait(b"AXIA: QEMU dashboard checkpoint failed", timeout=6)
            stalled.wait(b"AXIA: QEMU dashboard checkpoint unavailable", timeout=2)
            stalled.service.release_sync.set()
            before = dict(stalled.service.stats)
            time.sleep(6)
            if stalled.service.stats != before:
                raise RuntimeError("transporte com resposta atrasada enviou novas operações")
            stalled.input.sendall(b"3")
            stalled.wait(b"AXIA: QEMU screen trip", timeout=3)
        finally:
            stalled.close()
        startup_timeout_dir = os.path.join(directory, "startup-timeout")
        os.mkdir(startup_timeout_dir)
        startup_timeout = Guest(args.qemu, args.image, startup_timeout_dir, 7, hold_first_read=True)
        try:
            if not startup_timeout.service.read_started.wait(timeout=5):
                raise TimeoutError("leitura inicial para timeout não começou")
            startup_timeout.input.sendall(b"2")
            startup_timeout.wait(b"AXIA: QEMU screen engine", timeout=1.5)
            startup_timeout.wait(b"AXIA: QEMU dashboard checkpoint unavailable", timeout=6)
            startup_timeout.service.release_read.set()
            time.sleep(1)
            if startup_timeout.service.stats[b"W"] or startup_timeout.service.stats[b"S"]:
                raise RuntimeError("resposta atrasada da leitura causou gravação")
            startup_timeout.input.sendall(b"3")
            startup_timeout.wait(b"AXIA: QEMU screen trip", timeout=3)
        finally:
            startup_timeout.close()
    print("AXIA: QEMU dashboard persistence, reset and failures OK")


if __name__ == "__main__":
    main()
