#!/usr/bin/env python3
"""Capture the QEMU-only raspi0 display and verify its rendered contents."""
import argparse
import os
import socket
import subprocess
import tempfile
import time
from qemu_stack_probe import measure_stacks


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image")
    parser.add_argument("--qemu", default="qemu-system-arm")
    parser.add_argument("--probe", action="store_true", help="exercise the test-only pending IRQ probe")
    parser.add_argument("--save", help="save the captured PPM without overwriting")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="axia-display-") as directory:
        monitor = os.path.join(directory, "monitor.sock")
        serial = os.path.join(directory, "serial.sock")
        capture = os.path.join(directory, "screen.ppm")
        log_path = os.path.join(directory, "qemu.log")
        with open(log_path, "w+b") as log:
            process = subprocess.Popen(
                [args.qemu, "-M", "raspi0", "-display", "none",
                 "-serial", f"unix:{serial},server=on,wait=off",
                 "-monitor", f"unix:{monitor},server=on,wait=off",
                 "-semihosting-config", "enable=on,target=native", "-kernel", args.image],
                stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline:
                    if process.poll() is not None:
                        raise RuntimeError("QEMU encerrou antes da captura")
                    with open(log_path, "rb") as reader:
                        output = reader.read()
                    if b"AXIA: QEMU raspi0 display FAILED" in output:
                        raise RuntimeError("a imagem reportou falha")
                    if b"AXIA: QEMU raspi0 display ready" in output and os.path.exists(monitor):
                        break
                    time.sleep(0.05)
                else:
                    raise TimeoutError("imagem não apresentou o framebuffer em 30 segundos")

                with socket.socket(socket.AF_UNIX) as conn, socket.socket(socket.AF_UNIX) as input_conn:
                    conn.settimeout(5)
                    conn.connect(monitor)
                    input_conn.connect(serial)
                    def read_prompt():
                        response = b""
                        while b"(qemu)" not in response:
                            chunk = conn.recv(4096)
                            if not chunk:
                                raise RuntimeError("monitor QEMU desconectado")
                            response += chunk
                        return response

                    read_prompt()
                    def capture_pixels():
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
                        return pixels

                    def wait_for_screen(key, screen):
                        marker = f"AXIA: QEMU screen {screen}\n".encode()
                        with open(log_path, "rb") as reader:
                            previous = reader.read().count(marker)
                        input_conn.sendall(key)
                        deadline = time.monotonic() + 10
                        while time.monotonic() < deadline:
                            if process.poll() is not None:
                                raise RuntimeError("QEMU encerrou durante a navegação")
                            with open(log_path, "rb") as reader:
                                if reader.read().count(marker) > previous:
                                    return
                            time.sleep(0.02)
                        raise TimeoutError(f"sem confirmação da tela {screen}")

                    def wait_for_pixels(expected, equal):
                        deadline = time.monotonic() + 10
                        while time.monotonic() < deadline:
                            pixels = capture_pixels()
                            if (pixels == expected) == equal:
                                return pixels
                            time.sleep(0.05)
                        raise TimeoutError("tela não atualizou após o comando")

                    def wait_for_marker(marker, previous=0):
                        deadline = time.monotonic() + 10
                        while time.monotonic() < deadline:
                            with open(log_path, "rb") as reader:
                                count = reader.read().count(marker)
                            if count > previous:
                                return count
                            if process.poll() is not None:
                                raise RuntimeError("QEMU encerrou durante o teste")
                            time.sleep(0.02)
                        raise TimeoutError(f"mensagem não recebida: {marker!r}")

                    # QEMU may not have refreshed its display surface at the
                    # instant the guest finishes writing; retry boundedly.
                    deadline = time.monotonic() + 10
                    while time.monotonic() < deadline:
                        pixels = capture_pixels()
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
                            home = pixels
                            break
                        time.sleep(0.1)
                    else:
                        raise RuntimeError("o framebuffer capturado não contém o painel esperado")
                    # The unknown byte is ignored before the valid command.
                    wait_for_screen(b"x2", "engine")
                    engine = wait_for_pixels(home, False)
                    wait_for_screen(b"3", "trip")
                    trip = wait_for_pixels(engine, False)
                    if trip == home:
                        raise RuntimeError("a tela de viagem coincide com a tela inicial")
                    wait_for_screen(b"1", "home")
                    wait_for_pixels(home if args.probe else trip, args.probe)
                    wait_for_screen(b"]", "engine")
                    wait_for_pixels(engine if args.probe else home, args.probe)
                    wait_for_screen(b"[", "home")
                    wait_for_pixels(home if args.probe else engine, args.probe)
                    wait_for_screen(b"n", "home")
                    wait_for_pixels(home, False)
                    wait_for_screen(b"n", "home")
                    if args.probe:
                        wait_for_pixels(home, True)
                    # Probe feature injects UART data after its empty check,
                    # before WFI, with the IRQ already pending and masked.
                    print("AXIA: QEMU serial navigation and theme OK")
                    if args.probe:
                        # Keep the emulated video unchanged while kernel work
                        # continues. The adapter fails before copying pixels.
                        input_conn.sendall(b"p")
                        wait_for_marker(b"AXIA: QEMU presentation interrupted\n")
                        failure = b"AXIA: QEMU presentation failed\n"
                        first_failure = wait_for_marker(failure)
                        input_conn.sendall(b"2")
                        wait_for_marker(b"AXIA: QEMU deferred screen engine\n")
                        input_conn.sendall(b"3")
                        wait_for_marker(b"AXIA: QEMU deferred screen trip\n")
                        wait_for_marker(failure, first_failure)
                        if capture_pixels() != home:
                            raise AssertionError("a tela mudou durante a interrupção simulada")
                        input_conn.sendall(b"p")
                        wait_for_marker(b"AXIA: QEMU presentation resumed\n")
                        wait_for_marker(b"AXIA: QEMU presentation recovered\n")
                        wait_for_pixels(trip, True)
                        wait_for_screen(b"1", "home")
                        wait_for_pixels(home, True)
                        print("AXIA: QEMU presentation retry, IRQ input and framebuffer recovery OK")
                        input_conn.sendall(b"v")
                        wait_for_marker(b"AXIA: QEMU viewport inset\n")
                        inset_home = wait_for_pixels(home, False)
                        # The original red marker is outside the inset and must
                        # be cleared when the viewport changes.
                        offset = (71 * 480 + 14) * 3
                        if inset_home[offset:offset + 3] != b"\x00\x00\x00":
                            raise RuntimeError("área fora do viewport não foi limpa")
                        wait_for_screen(b"2", "engine")
                        wait_for_pixels(inset_home, False)
                        wait_for_screen(b"1", "home")
                        wait_for_pixels(inset_home, True)
                        input_conn.sendall(b"v")
                        wait_for_marker(b"AXIA: QEMU viewport full\n")
                        wait_for_pixels(home, True)
                        print("AXIA: QEMU viewport change, navigation and restoration OK")
                        with open(log_path, "rb") as reader:
                            if b"AXIA: QEMU partial copy boundaries OK" not in reader.read():
                                raise RuntimeError("prova dos limites da cópia parcial não foi executada")
                        wait_for_screen(b"t", "engine")
                        wait_for_pixels(engine, True)
                        with open(log_path, "rb") as reader:
                            if b"AXIA: QEMU pending UART IRQ before WFI" not in reader.read():
                                raise RuntimeError("a prova de IRQ pendente não foi executada")
                        print("AXIA: QEMU pending IRQ before WFI OK")
                        input_conn.sendall(b"u")
                        deadline = time.monotonic() + 10
                        marker = b"AXIA: QEMU pending timer IRQ before WFI"
                        while time.monotonic() < deadline:
                            with open(log_path, "rb") as reader:
                                output = reader.read()
                            if marker in output:
                                break
                            time.sleep(0.02)
                        else:
                            raise TimeoutError("prova de IRQ do temporizador não foi executada")
                        ticks = output.count(b"AXIA: QEMU timer tick")
                        deadline = time.monotonic() + 10
                        while time.monotonic() < deadline:
                            with open(log_path, "rb") as reader:
                                if reader.read().count(b"AXIA: QEMU timer tick") > ticks:
                                    break
                            time.sleep(0.02)
                        else:
                            raise TimeoutError("WFI não acordou para o temporizador pendente")
                        print("AXIA: QEMU pending timer IRQ before WFI OK")
                        wait_for_screen(b"1", "home")
                        static_home = wait_for_pixels(home, True)
                        input_conn.sendall(b"l")
                        wait_for_marker(b"AXIA: QEMU live telemetry enabled")
                        wait_for_marker(b"AXIA: QEMU telemetry update")
                        first = wait_for_pixels(static_home, False)
                        with open(log_path, "rb") as reader:
                            updates = reader.read().count(b"AXIA: QEMU telemetry update")
                        wait_for_marker(b"AXIA: QEMU telemetry update", updates)
                        second = wait_for_pixels(first, False)
                        wait_for_marker(b"AXIA: QEMU partial presentation")
                        with open(log_path, "rb") as reader:
                            output = reader.read()
                        if (b"AXIA: QEMU live telemetry enabled" not in output
                                or output.count(b"AXIA: QEMU telemetry update") < 2):
                            raise RuntimeError("atualizações periódicas não foram observadas")
                        if second == static_home:
                            raise RuntimeError("telemetria retornou inesperadamente ao início")
                        print("AXIA: QEMU timer-driven telemetry updates OK")

                        # Repeat the outage with live timers and supervision.
                        # Inputs and telemetry must progress while video stays frozen.
                        with open(log_path, "rb") as reader:
                            output = reader.read()
                        interrupted_count = output.count(b"AXIA: QEMU presentation interrupted\n")
                        failed_count = output.count(b"AXIA: QEMU presentation failed\n")
                        deferred_count = output.count(b"AXIA: QEMU deferred screen engine\n")
                        resumed_count = output.count(b"AXIA: QEMU presentation resumed\n")
                        recovered_count = output.count(b"AXIA: QEMU presentation recovered\n")
                        input_conn.sendall(b"p")
                        wait_for_marker(b"AXIA: QEMU presentation interrupted\n", interrupted_count)
                        wait_for_marker(b"AXIA: QEMU presentation failed\n", failed_count)
                        frozen = capture_pixels()
                        with open(log_path, "rb") as reader:
                            output = reader.read()
                        ticks = output.count(b"AXIA: QEMU telemetry update")
                        permits = output.count(b"AXIA: QEMU supervision permit")
                        input_conn.sendall(b"2")
                        wait_for_marker(b"AXIA: QEMU deferred screen engine\n", deferred_count)
                        wait_for_marker(b"AXIA: QEMU telemetry update", ticks)
                        wait_for_marker(b"AXIA: QEMU supervision permit", permits)
                        if capture_pixels() != frozen:
                            raise AssertionError("vídeo mudou enquanto a apresentação estava interrompida")
                        input_conn.sendall(b"p")
                        wait_for_marker(b"AXIA: QEMU presentation resumed\n", resumed_count)
                        wait_for_marker(b"AXIA: QEMU presentation recovered\n", recovered_count)
                        def title(frame):
                            return b"".join(frame[(y * 480 + 15) * 3:(y * 480 + 160) * 3]
                                            for y in range(84, 101))
                        deadline = time.monotonic() + 10
                        while title(capture_pixels()) != title(engine):
                            if time.monotonic() >= deadline:
                                raise TimeoutError("tela de motor não apareceu após recuperação")
                            time.sleep(0.05)
                        with open(log_path, "rb") as reader:
                            if b"AXIA: QEMU supervision fault" in reader.read():
                                raise AssertionError("supervisão falhou durante a interrupção")
                        print("AXIA: QEMU telemetry and supervision continue during display outage OK")
                        def speed_region(pixels):
                            return b"".join(pixels[(y * 480 + 14) * 3:(y * 480 + 192) * 3]
                                            for y in range(102, 185))

                        wait_for_marker(b"AXIA: QEMU trip accumulated")
                        wait_for_screen(b"3", "trip")
                        trip_running = capture_pixels()
                        wait_for_pixels(trip_running, False)
                        wait_for_screen(b"1", "home")
                        input_conn.sendall(b"d")
                        wait_for_marker(b"AXIA: QEMU UART and timer handlers OK")
                        with open(log_path, "rb") as reader:
                            output = reader.read()
                        previous_trip = output.count(b"AXIA: QEMU screen trip\n")
                        previous_home = output.count(b"AXIA: QEMU screen home\n")
                        input_conn.sendall(b"q")
                        wait_for_marker(b"AXIA: QEMU queued input probe")
                        wait_for_marker(b"AXIA: QEMU screen trip\n", previous_trip)
                        wait_for_marker(b"AXIA: QEMU screen home\n", previous_home)
                        print("AXIA: QEMU IRQ handlers and queued input backlog OK")
                        input_conn.sendall(b"o")
                        wait_for_marker(b"AXIA: QEMU UART input lost")
                        print("AXIA: QEMU IRQ input overflow reported OK")
                        with open(log_path, "rb") as reader:
                            prior_incomplete = reader.read().count(b"AXIA: QEMU trip distance incomplete")
                        input_conn.sendall(b"f")
                        backups = wait_for_marker(b"AXIA: QEMU speed source backup")
                        with open(log_path, "rb") as reader:
                            ticks = reader.read().count(b"AXIA: QEMU telemetry update")
                        wait_for_marker(b"AXIA: QEMU telemetry update", ticks + 1)
                        with open(log_path, "rb") as reader:
                            if reader.read().count(b"AXIA: QEMU trip distance incomplete") != prior_incomplete:
                                raise RuntimeError("troca para reserva válida interrompeu a viagem")
                        input_conn.sendall(b"b")
                        wait_for_marker(b"AXIA: QEMU speed source unavailable")
                        wait_for_marker(b"AXIA: QEMU trip distance incomplete", prior_incomplete)
                        input_conn.sendall(b"b")
                        wait_for_marker(b"AXIA: QEMU speed source backup", backups)
                        input_conn.sendall(b"f")
                        wait_for_marker(b"AXIA: QEMU speed source primary")
                        print("AXIA: QEMU speed source failover and recovery OK")
                        input_conn.sendall(b"s")
                        wait_for_marker(b"AXIA: QEMU telemetry paused")
                        # Allow an in-flight sample to finish, then let its own
                        # freshness deadline expire without sending any input.
                        time.sleep(1)
                        before = speed_region(capture_pixels())
                        time.sleep(6)
                        stale = speed_region(capture_pixels())
                        if stale == before:
                            raise RuntimeError("velocidade não expirou durante a interrupção")
                        with open(log_path, "rb") as reader:
                            incomplete_before_resume = reader.read().count(b"AXIA: QEMU trip distance incomplete")
                        input_conn.sendall(b"s")
                        wait_for_marker(b"AXIA: QEMU telemetry resumed")
                        wait_for_marker(b"AXIA: QEMU trip distance incomplete", incomplete_before_resume)
                        deadline = time.monotonic() + 10
                        while time.monotonic() < deadline:
                            if speed_region(capture_pixels()) != stale:
                                break
                            time.sleep(0.05)
                        else:
                            raise TimeoutError("velocidade não foi recuperada")
                        input_conn.sendall(b"r")
                        wait_for_marker(b"AXIA: QEMU trip reset")
                        with open(log_path, "rb") as reader:
                            output = reader.read()
                        incomplete = output.count(b"AXIA: QEMU trip distance incomplete")
                        ticks = output.count(b"AXIA: QEMU telemetry update")
                        wait_for_marker(b"AXIA: QEMU telemetry update", ticks)
                        with open(log_path, "rb") as reader:
                            if reader.read().count(b"AXIA: QEMU trip distance incomplete") != incomplete:
                                raise RuntimeError("reinício não restaurou a qualidade da viagem")
                        print("AXIA: QEMU outage, expiry, trip gap and reset OK")
                        # Inject a numerically invalid primary. The secondary
                        # must take over without breaking the trip, and a loss
                        # of both sources must show the same unavailable value
                        # as the previously captured expiry case.
                        with open(log_path, "rb") as reader:
                            output = reader.read()
                        backups = output.count(b"AXIA: QEMU speed source backup")
                        incomplete = output.count(b"AXIA: QEMU trip distance incomplete")
                        input_conn.sendall(b"i")
                        wait_for_marker(b"AXIA: QEMU speed source backup", backups)
                        with open(log_path, "rb") as reader:
                            ticks = reader.read().count(b"AXIA: QEMU telemetry update")
                        wait_for_marker(b"AXIA: QEMU telemetry update", ticks + 1)
                        with open(log_path, "rb") as reader:
                            output = reader.read()
                        if output.count(b"AXIA: QEMU trip distance incomplete") != incomplete:
                            raise RuntimeError("reserva válida não preservou a continuidade da viagem")
                        unavailable = output.count(b"AXIA: QEMU speed source unavailable")
                        input_conn.sendall(b"b")
                        wait_for_marker(b"AXIA: QEMU speed source unavailable", unavailable)
                        wait_for_marker(b"AXIA: QEMU trip distance incomplete", incomplete)
                        deadline = time.monotonic() + 10
                        while time.monotonic() < deadline:
                            if speed_region(capture_pixels()) == stale:
                                break
                            time.sleep(0.05)
                        else:
                            raise TimeoutError("velocidade inválida permaneceu visível")
                        with open(log_path, "rb") as reader:
                            backups = reader.read().count(b"AXIA: QEMU speed source backup")
                        input_conn.sendall(b"b")
                        wait_for_marker(b"AXIA: QEMU speed source backup", backups)
                        with open(log_path, "rb") as reader:
                            primary = reader.read().count(b"AXIA: QEMU speed source primary")
                        input_conn.sendall(b"i")
                        wait_for_marker(b"AXIA: QEMU speed source primary", primary)
                        print("AXIA: QEMU invalid speed, fallback, display and trip gap OK")
                        def monitor_command(command):
                            conn.sendall(command.encode())
                            return read_prompt()
                        monitor_command("stop\n")
                        try:
                            usage = measure_stacks(args.image, directory, monitor_command, ("system", "irq"))
                        finally:
                            monitor_command("cont\n")
                        print("AXIA: QEMU live dashboard written stack: " + usage)
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
