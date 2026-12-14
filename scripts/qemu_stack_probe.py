"""Inspect painted QEMU stacks; this reports written bytes, not a maximum."""
import os
import subprocess


def observed_written_bytes(data):
    """Report the distance from the first changed word to the top."""
    size = len(data)
    if size == 0 or size % 4:
        raise AssertionError("invalid stack capture size")
    first = next((i for i in range(0, size, 4) if data[i:i+4] != b"\xa5" * 4), size)
    if first == 0 or first == size:
        raise AssertionError("stack exhausted or was not painted/exercised")
    return size - first


def measure_stacks(image, directory, monitor_command, names):
    wanted = ("__stack_bottom", "__stack_top", "display_irq_stack",
              "display_irq_stack_top", "display_fault_stack", "display_fault_stack_top")
    output = subprocess.run(["nm", "-n", image], check=True, capture_output=True, text=True).stdout
    symbols = {}
    for line in output.splitlines():
        parts = line.split()
        if len(parts) == 3 and parts[2] in wanted:
            symbols[parts[2]] = int(parts[0], 16)
    if set(symbols) != set(wanted):
        raise RuntimeError(f"missing QEMU stack symbols: {set(wanted) - set(symbols)}")
    bounds = {"system": (symbols["__stack_bottom"], symbols["__stack_top"]),
              "irq": (symbols["display_irq_stack"], symbols["display_irq_stack_top"]),
              "fault": (symbols["display_fault_stack"], symbols["display_fault_stack_top"])}
    usage = []
    for name in names:
        bottom, top = bounds[name]
        size = top - bottom
        if size <= 0 or size > 1024 * 1024 or size % 4:
            raise AssertionError(f"invalid {name} stack bounds")
        path = os.path.join(directory, f"{name}.bin")
        try:
            os.unlink(path)
        except FileNotFoundError:
            pass
        response = monitor_command(f'pmemsave 0x{bottom:x} {size} "{path}"\n')
        if not os.path.exists(path):
            raise RuntimeError(f"stack capture failed: {response!r}")
        with open(path, "rb") as saved:
            data = saved.read()
        if len(data) != size:
            raise AssertionError(f"incomplete {name} stack capture")
        try:
            written = observed_written_bytes(data)
        except AssertionError as error:
            raise AssertionError(f"{name}: {error}") from error
        usage.append(f"{name}={written}/{size}")
    return ", ".join(usage)
