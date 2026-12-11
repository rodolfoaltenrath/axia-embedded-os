#!/usr/bin/env python3
"""Exercise isolated QEMU checkpoint RPC with host fsync and injected failures."""
import argparse
import os
import socket
import subprocess
import tempfile
import time

RECORD_SIZE = 36
MARKERS = [
    b"AXIA: QEMU storage checkpoints saved",
    b"AXIA: QEMU storage restart restored conservatively",
    b"AXIA: QEMU storage corrupt slot recovered",
    b"AXIA: QEMU storage interrupted write recovered",
    b"AXIA: QEMU storage sync failure reloaded",
    b"AXIA: QEMU storage read failure propagated",
    b"AXIA: QEMU storage malformed stream rejected",
    b"AXIA: QEMU storage retry and no-op policy OK",
]


def read_exact(conn, size):
    result = bytearray()
    while len(result) < size:
        chunk = conn.recv(size - len(result))
        if not chunk:
            raise EOFError("serial disconnected during request")
        result.extend(chunk)
    return bytes(result)


def sync_directory(directory):
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def run_guest(qemu, image, directory, mode):
    socket_path = os.path.join(directory, f"rpc-{mode}.sock")
    log_path = os.path.join(directory, f"qemu-{mode}.log")
    pending = None
    dirty = set()
    stats = {b"R": 0, b"W": 0, b"S": 0, b"M": 0}
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
        listener.bind(socket_path)
        listener.listen(1)
        listener.settimeout(20)
        with open(log_path, "w+b") as log:
            process = subprocess.Popen(
                [qemu, "-M", "raspi0", "-display", "none", "-monitor", "none",
                 "-serial", f"unix:{socket_path}",
                 "-semihosting-config", "enable=on,target=native", "-kernel", image],
                stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                conn, _ = listener.accept()
                with conn:
                    conn.settimeout(2)
                    deadline = time.monotonic() + 30
                    while time.monotonic() < deadline:
                        try:
                            command = conn.recv(1)
                        except socket.timeout:
                            if process.poll() is not None:
                                break
                            continue
                        if not command:
                            break
                        if command not in stats:
                            raise RuntimeError(f"comando RPC inválido: {command!r}")
                        stats[command] += 1
                        if command == b"M":
                            if stats[b"M"] != 1:
                                raise RuntimeError("pedido de modo repetido")
                            conn.sendall(bytes([mode]))
                        elif command == b"R":
                            slot = read_exact(conn, 1)[0]
                            if mode == 6 and stats[b"R"] == 1:
                                conn.sendall(b"\x02")
                                continue
                            if slot > 1 or (mode == 5 and stats[b"R"] == 1):
                                conn.sendall(b"\x01")
                                continue
                            path = os.path.join(directory, f"slot-{slot}.bin")
                            try:
                                with open(path, "rb") as source:
                                    data = source.read(RECORD_SIZE + 1)
                                if len(data) != RECORD_SIZE or data == b"\xff" * RECORD_SIZE:
                                    data = bytes(RECORD_SIZE)
                            except FileNotFoundError:
                                data = b"\xff" * RECORD_SIZE
                            except OSError:
                                conn.sendall(b"\x01")
                                continue
                            conn.sendall(b"\x00" + data)
                        elif command == b"W":
                            slot = read_exact(conn, 1)[0]
                            data = read_exact(conn, RECORD_SIZE)
                            if slot > 1 or pending is not None:
                                conn.sendall(b"\x01")
                                continue
                            path = os.path.join(directory, f"slot-{slot}.bin")
                            try:
                                dirty.add(path)
                                pending = open(path, "wb")
                                if mode == 3 or (mode == 7 and stats[b"W"] == 1):
                                    if pending.write(data[:12]) != 12:
                                        raise OSError("short injected write")
                                    pending.flush()
                                    pending.close()
                                    pending = None
                                    conn.sendall(b"\x01")
                                else:
                                    if pending.write(data) != len(data):
                                        raise OSError("short checkpoint write")
                                    pending.flush()
                                    conn.sendall(b"\x00")
                            except OSError:
                                if pending is not None:
                                    pending.close()
                                    pending = None
                                conn.sendall(b"\x01")
                        else:  # sync
                            if pending is None:
                                conn.sendall(b"\x01")
                                continue
                            try:
                                if mode == 4:
                                    raise OSError("injected sync failure")
                                pending.close()
                                pending = None
                                for path in sorted(dirty):
                                    with open(path, "r+b") as item:
                                        os.fsync(item.fileno())
                                sync_directory(directory)
                                dirty.clear()
                                conn.sendall(b"\x00")
                            except OSError:
                                if pending is not None:
                                    pending.close()
                                    pending = None
                                conn.sendall(b"\x01")
                    else:
                        raise TimeoutError("bancada de armazenamento excedeu 30 segundos")
                process.wait(timeout=5)
                log.flush()
                with open(log_path, "rb") as reader:
                    output = reader.read()
                if process.returncode != 0 or MARKERS[mode] not in output or b"FAILED" in output:
                    raise RuntimeError(f"bancada {mode} falhou: {output!r}")
                print(MARKERS[mode].decode())
                return stats
            finally:
                if pending is not None:
                    pending.close()
                if process.poll() is None:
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
    with tempfile.TemporaryDirectory(prefix="axia-storage-") as directory:
        first = run_guest(args.qemu, args.image, directory, 0)
        if first[b"W"] != 2 or first[b"S"] != 2:
            raise RuntimeError("os dois checkpoints não foram sincronizados")
        slot0 = os.path.join(directory, "slot-0.bin")
        slot1 = os.path.join(directory, "slot-1.bin")
        with open(slot0, "rb") as source:
            original = source.read()
        run_guest(args.qemu, args.image, directory, 1)
        with open(slot1, "r+b") as target:
            target.write(b"\x00")
            target.flush()
            os.fsync(target.fileno())
        run_guest(args.qemu, args.image, directory, 2)
        failed = run_guest(args.qemu, args.image, directory, 3)
        if failed[b"W"] != 1 or failed[b"S"] != 0:
            raise RuntimeError("falha parcial não foi aplicada ao caminho esperado")
        with open(slot0, "rb") as source:
            if source.read() != original:
                raise RuntimeError("falha na gravação alterou o outro slot")
        failed_sync = run_guest(args.qemu, args.image, directory, 4)
        if failed_sync[b"S"] != 1:
            raise RuntimeError("falha de sincronização não foi exercitada")
        with open(slot0, "rb") as source:
            if source.read() != original:
                raise RuntimeError("falha de sincronização alterou o outro slot")
        failed_read = run_guest(args.qemu, args.image, directory, 5)
        if failed_read[b"W"] or failed_read[b"S"]:
            raise RuntimeError("falha de leitura não deve gerar gravação")
        malformed = run_guest(args.qemu, args.image, directory, 6)
        if malformed[b"R"] != 1 or malformed[b"W"] or malformed[b"S"]:
            raise RuntimeError("transporte inválido deve impedir novas operações")
        retry = run_guest(args.qemu, args.image, directory, 7)
        if retry[b"W"] != 2 or retry[b"S"] != 1:
            raise RuntimeError("repetição ou supressão de escrita não foi exercitada")
    print("AXIA: QEMU storage restart and fault tests OK")


if __name__ == "__main__":
    main()
