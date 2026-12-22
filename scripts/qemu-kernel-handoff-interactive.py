#!/usr/bin/env python3
"""Exercise a relocated Axia kernel through the QEMU virt PL011, not the GPS."""
import argparse
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
import time

FRAME_BYTES = 480 * 272 * 2


def symbol_address(image, name):
    lines = subprocess.run(['nm', '-n', image], check=True, capture_output=True, text=True).stdout.splitlines()
    matches = [int(parts[0], 16) for line in lines if len(parts := line.split()) == 3 and parts[2] == name]
    if len(matches) != 1:
        raise RuntimeError(f'expected one {name} symbol, found {len(matches)}')
    return matches[0]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('image')
    parser.add_argument('references')
    parser.add_argument('--fragmented-image', help='AXKP image loaded through reordered physical pages')
    args = parser.parse_args()
    address = symbol_address(args.image, 'pixels')
    image_address = symbol_address(args.image, 'image') if args.fragmented_image else None
    physical_pages = None
    if args.fragmented_image:
        packed = Path(args.fragmented_image).read_bytes()
        magic, size, _, count = struct.unpack_from('<4sIII', packed)
        offset = 16 + count * 4
        if magic != b'AXKP' or len(packed) != offset + size or size < 8192:
            raise RuntimeError('invalid fragmented AXKP test image')
        relocated = bytearray(packed[offset:])
        for i in range(count):
            target = struct.unpack_from('<I', packed, 16 + i * 4)[0]
            value = struct.unpack_from('<I', relocated, target)[0]
            struct.pack_into('<I', relocated, target, value + 0x80000000)
        if relocated[:4096] == relocated[4096:8192]:
            raise RuntimeError('first image pages are indistinguishable')
        physical_pages = relocated[4096:8192] + relocated[:4096]
    references = {name: (Path(args.references) / f'{name}.raw').read_bytes()
                  for name in ('initial', 'engine', 'trip', 'home', 'telemetry', 'expired',
                               'engine-expired', 'home-expired', 'recovered', 'expired-again')}
    if any(len(frame) != FRAME_BYTES for frame in references.values()):
        raise RuntimeError('invalid reference frame size')
    if (len({references['initial'], references['engine'], references['trip']}) != 3
            or references['telemetry'] == references['home']
            or references['expired'] == references['telemetry']
            or references['recovered'] == references['home-expired']
            or references['expired-again'] == references['recovered']):
        raise RuntimeError('reference frames do not exercise the requested changes')

    with tempfile.TemporaryDirectory(prefix='axia-handoff-interactive-') as directory:
        qmp_path = os.path.join(directory, 'qmp.sock')
        serial_path = os.path.join(directory, 'serial.sock')
        frame_path = os.path.join(directory, 'frame.raw')
        log_path = os.path.join(directory, 'qemu.log')
        with open(log_path, 'w+b') as log:
            process = subprocess.Popen([
                'qemu-system-arm', '-M', 'virt,secure=off,virtualization=off', '-cpu', 'cortex-a7', '-m', '128M',
                '-smp', '1', '-nic', 'none', '-display', 'none', '-monitor', 'none',
                '-serial', f'unix:{serial_path},server=on,wait=off', '-S',
                '-qmp', f'unix:{qmp_path},server=on,wait=off',
                '-semihosting-config', 'enable=on,target=native', '-kernel', args.image,
            ], stdout=log, stderr=subprocess.STDOUT)
            try:
                deadline = time.monotonic() + 30
                while not all(os.path.exists(p) for p in (qmp_path, serial_path)):
                    if process.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError('QEMU sockets unavailable')
                    time.sleep(0.02)
                with socket.socket(socket.AF_UNIX) as qmp_conn, socket.socket(socket.AF_UNIX) as serial:
                    qmp_conn.settimeout(20)
                    serial.settimeout(20)
                    qmp_conn.connect(qmp_path)
                    serial.connect(serial_path)
                    qmp = qmp_conn.makefile('rwb', buffering=0)

                    def receive():
                        line = qmp.readline()
                        if not line:
                            raise RuntimeError('QMP disconnected')
                        return json.loads(line)

                    def command(name, arguments=None):
                        request = {'execute': name}
                        if arguments is not None:
                            request['arguments'] = arguments
                        qmp.write(json.dumps(request).encode() + b'\n')
                        while True:
                            response = receive()
                            if 'error' in response:
                                raise RuntimeError(f'QMP error: {response}')
                            if 'return' in response:
                                return response['return']

                    def ack(expected):
                        actual = serial.recv(1)
                        if actual != expected:
                            raise RuntimeError(f'UART response {actual!r}, expected {expected!r}')

                    def capture(start, length):
                        response = command('human-monitor-command', {'command-line':
                            f'pmemsave 0x{start:x} {length} "{frame_path}"'})
                        if response:
                            raise RuntimeError(f'frame capture failed: {response}')
                        return Path(frame_path).read_bytes()

                    def compare(name):
                        if capture(address, FRAME_BYTES) != references[name]:
                            raise AssertionError(f'{name} frame differs from host reference')

                    if 'QMP' not in receive():
                        raise RuntimeError('missing QMP greeting')
                    command('qmp_capabilities')
                    command('cont')
                    ack(b'R')
                    compare('initial')
                    if physical_pages is not None and capture(image_address, 8192) != physical_pages:
                        raise AssertionError('fragment backing mismatch in physical RAM')
                    for event, expected, frame in [
                        (b'i', b'I', 'initial'),
                        (b'e', b'D', 'engine'),
                        (b't', b'D', 'trip'),
                        (b'h', b'D', 'home'),
                        (b's', b'D', 'telemetry'),
                        (b'?', b'!', 'telemetry'),
                        (b'x', b'D', 'expired'),
                        (b'i', b'I', 'expired'),
                        (b'e', b'D', 'engine-expired'),
                        (b'h', b'D', 'home-expired'),
                        (b's', b'D', 'recovered'),
                        (b'x', b'D', 'expired-again'),
                    ]:
                        serial.sendall(event)
                        ack(expected)
                        compare(frame)
                    serial.sendall(b'q')
                    if process.wait(timeout=20) != 0:
                        raise RuntimeError('QEMU guest did not finish successfully')
                    print('AXIA: relocated interactive kernel, navigation and expiry OK')
            except Exception:
                log.flush()
                log.seek(0)
                print(f'QEMU log: {log.read().decode(errors="replace")}')
                raise
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


if __name__ == '__main__':
    main()
