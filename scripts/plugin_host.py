"""Sample the release plugin_host example in fresh processes, from the workspace root."""

import argparse
import ctypes
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Timer

ROOT = Path('target/plugin-host')
STAGES = ('engine', 'compile', 'register', 'dispatch', 'collect', 'first_edit', 'reload', 'unload')


class Counters(ctypes.Structure):
    # PROCESS_MEMORY_COUNTERS_EX: two DWORDs followed by nine SIZE_Ts.
    _fields_ = [('size', ctypes.c_uint32), ('faults', ctypes.c_uint32)] + [
        (name, ctypes.c_size_t) for name in (
            'peak_ws', 'ws', 'peak_paged', 'paged', 'peak_nonpaged', 'nonpaged',
            'pagefile', 'peak_pagefile', 'private',
        )
    ]


def memory(child):
    if os.name == 'nt':
        data = Counters()
        data.size = ctypes.sizeof(data)
        if not ctypes.windll.kernel32.K32GetProcessMemoryInfo(
            ctypes.c_void_p(int(child._handle)), ctypes.byref(data), data.size
        ):
            raise ctypes.WinError()
        return {'rss': data.ws, 'private': data.private}
    if sys.platform == 'linux':
        status = Path(f'/proc/{child.pid}/status').read_text()
        rss = next(line for line in status.splitlines() if line.startswith('VmRSS:'))
        return {'rss': int(rss.split()[1]) * 1024}
    rss = subprocess.check_output(['ps', '-o', 'rss=', '-p', str(child.pid)], text=True)
    return {'rss': int(rss) * 1024}


def build_executable() -> Path:
    output = subprocess.check_output(
        ['cargo', 'build', '--release', '--locked', '-p', 'kagari', '--features',
         'cancellation', '--example', 'plugin_host', '--message-format=json-render-diagnostics'],
        encoding='utf-8',
    )
    executables = []
    for line in output.splitlines():
        message = json.loads(line)
        target = message.get('target', {})
        if (message.get('reason') == 'compiler-artifact'
                and target.get('name') == 'plugin_host'
                and target.get('kind') == ['example']
                and message.get('executable')):
            executables.append(Path(message['executable']))
    if len(executables) != 1:
        raise ValueError(f'expected one plugin_host example executable artifact, got {len(executables)}')
    return executables[0].resolve()


def sample(executable, mode, directory):
    stages = STAGES[:1] if mode == 'engine' else STAGES
    rows = {}
    with subprocess.Popen(
        [executable, '--measure', mode, directory], text=True, stdout=subprocess.PIPE,
        stdin=subprocess.PIPE,
    ) as child:
        # Bound the blocking reads too, not just the wait after the last ACK.
        deadline = Timer(300, child.kill)
        deadline.start()
        try:
            for expected in stages:
                line = child.stdout.readline()
                if not line:
                    raise RuntimeError(f'{mode}: missing {expected} result')
                marker = json.loads(line)
                if marker['stage'] != expected or marker['ns'] < 0:
                    raise ValueError(f'{mode}: unexpected marker {marker}')
                rows[expected] = {'ns': marker['ns'], **memory(child)}
                child.stdin.write('\n')
                child.stdin.flush()
            child.stdin.close()
            if child.wait(timeout=30) or child.stdout.read():
                raise RuntimeError(f'{mode}: unexpected child exit or output')
        finally:
            deadline.cancel()
            deadline.join()
            if child.poll() is None:
                child.kill()
                child.wait()
    return rows


def deliveries(directory):
    files = list((directory / 'cache/sdk').glob('*/delivery.bin'))
    if len(files) != 50:
        raise RuntimeError(f'expected 50 independent deliveries, found {len(files)}')
    # A replacement includes the previous generation in its seal, even for identical text.
    result = {}
    for path in files:
        with path.open('rb') as stream:
            seal = stream.read(32)
        if len(seal) != 32:
            raise ValueError(f'incomplete delivery: {path}')
        result[path] = (seal, path.stat().st_mtime_ns)
    return result


def run(executable):
    block = {}
    for mode in ('engine', 'one', 'uncached', 'cold'):
        with TemporaryDirectory(dir=ROOT.resolve()) as directory:
            path = Path(directory)
            block[mode] = sample(executable, mode, path)
            if mode == 'cold':
                before = deliveries(path)
                block['warm'] = sample(executable, 'warm', path)
                if deliveries(path) != before:
                    raise RuntimeError('warm process replaced a cached delivery')
            elif (path / 'cache').exists():
                raise RuntimeError(f'{mode}: unexpected disk cache')
    return block


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--runs', type=int, default=3)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error('expected at least one run')
    ROOT.mkdir(parents=True, exist_ok=True)
    executable = build_executable()
    results = []
    with (ROOT / 'samples.jsonl').open('w', encoding='utf-8') as log:
        for _ in range(args.runs):
            block = run(executable)
            print(json.dumps(block), file=log, flush=True)
            results.append(block)
    print('mode stage median_ms rss_MiB private_MiB')
    for mode, stages in results[0].items():
        for stage in stages:
            rows = [block[mode][stage] for block in results]
            print(mode, stage, f"{median(row['ns'] for row in rows) / 1e6:.3f}",
                  *(f'{median(row[key] for row in rows) / 2**20:.2f}'
                    for key in ('rss', 'private') if key in rows[0]))


if __name__ == '__main__':
    main()
