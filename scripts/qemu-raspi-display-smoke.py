#!/usr/bin/env python3
"""Capture the QEMU-only raspi0 display and verify its rendered contents."""
import argparse
import os
import socket
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image")
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--save", help="save the captured PPM without overwriting")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="axia-display-") as directory:
        monitor = os.path.join(directory, "monitor.sock")
        capture = os.path.join(directory, "screen.ppm")
        log_path = os.path.join(directory, "qemu.log")
        with open(log_path, "w+b") as log:
            process = subprocess.Popen(
                [args.qemu, "-M", "raspi0", "-display", "none", "-serial", "none",
                 "-monitor", f"unix:{monitor},server=on,wait=off",
                 "-semihosting-config", "enable=on,target=native", "-kernel", args.image],
                stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline:
                    if process.poll() is not None:
                        raise RuntimeError("QEMU encerrou antes da captura")
                    log.seek(0)
                    output = log.read()
                    if b"AXIA: QEMU raspi0 display FAILED" in output:
                        raise RuntimeError("a imagem reportou falha")
                    if b"AXIA: QEMU raspi0 display ready" in output and os.path.exists(monitor):
                        break
                    time.sleep(0.05)
                else:
                    raise TimeoutError("imagem não apresentou o framebuffer em 30 segundos")

                with socket.socket(socket.AF_UNIX) as conn:
                    conn.settimeout(5)
                    conn.connect(monitor)
                    def read_prompt():
                        response = b""
                        while b"(qemu)" not in response:
                            chunk = conn.recv(4096)
                            if not chunk:
                                raise RuntimeError("monitor QEMU desconectado")
                            response += chunk
                        return response

                    read_prompt()
                    # QEMU may not have refreshed its display surface at the
                    # instant the guest finishes writing; retry boundedly.
                    deadline = time.monotonic() + 10
                    while time.monotonic() < deadline:
                        conn.sendall(f"screendump {capture}\n".encode())
                        response = read_prompt()
                        if not os.path.exists(capture):
                            raise RuntimeError(f"captura falhou: {response!r}")
                        with open(capture, "rb") as picture:
                            magic, dimensions, maximum, pixels = picture.read().split(b"\n", 3)
                        if magic != b"P6" or dimensions != b"480 272" or maximum != b"255":
                            raise RuntimeError("formato ou resolução inesperados")
                        if len(pixels) != 480 * 272 * 3:
                            raise RuntimeError("captura incompleta")
                        colors = set(zip(pixels[0::3], pixels[1::3], pixels[2::3]))
                        def pixel(x, y):
                            offset = (y * 480 + x) * 3
                            return tuple(pixels[offset:offset + 3])
                        red = pixel(14, 71)
                        green = pixel(16, 214)
                        speed = pixel(20, 145)
                        if (len(colors) > 20 and red[0] > 150 and red[0] > red[1] * 2
                                and green[1] > green[0] and green[1] > green[2]
                                and min(speed) > 180):
                            if args.save:
                                with open(capture, "rb") as source, open(args.save, "xb") as destination:
                                    destination.write(source.read())
                            print(f"AXIA: QEMU display capture OK (480x272, {len(colors)} cores)")
                            break
                        time.sleep(0.1)
                    else:
                        raise RuntimeError("o framebuffer capturado não contém o painel esperado")
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
