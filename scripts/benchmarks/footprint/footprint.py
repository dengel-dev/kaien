#!/usr/bin/env python3
"""Measure a fresh Debian 12 arm64 VM with Docker and Kaien 0.10.0.

Run as root only inside a dedicated disposable Linux VM. This sampler
records process PSS/RSS, controller cgroup memory, and guest used RAM.
"""
import argparse
import json
import pathlib
import subprocess
import time

def command(*args):
    return subprocess.check_output(args, text=True, timeout=15).strip()

def values(path):
    return {row.split(':', 1)[0]: int(row.split()[1])
            for row in pathlib.Path(path).read_text().splitlines()
            if ':' in row and len(row.split()) >= 2 and row.split()[1].isdigit()}

def process(pid):
    row = values(f'/proc/{pid}/smaps_rollup')
    return {'pid': pid, 'pss_kib': row['Pss'], 'rss_kib': row['Rss']}

def unit(name):
    pid = int(command('systemctl', 'show', '-p', 'MainPID', '--value', name))
    if not pid:
        return None
    cg = command('systemctl', 'show', '-p', 'ControlGroup', '--value', name)
    root = pathlib.Path('/sys/fs/cgroup') / cg.lstrip('/')
    pids = sorted({int(p) for f in root.rglob('cgroup.procs') for p in f.read_text().split()})
    return {'main': process(pid), 'processes': [process(p) for p in pids],
            'cgroup_bytes': int((root / 'memory.current').read_text())}

def sample():
    mem = values('/proc/meminfo')
    return {'guest_used_kib': mem['MemTotal'] - mem['MemAvailable'],
            'guest_total_kib': mem['MemTotal'],
            'controller': unit('kaien.service'), 'docker': unit('docker.service'),
            'containerd': unit('containerd.service')}

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('phase', choices=['docker_only','controller_idle','one_app_idle'])
    parser.add_argument('--seconds', type=int, default=30)
    parser.add_argument('--rounds', type=int, default=3)
    args = parser.parse_args()
    for trial in range(1, args.rounds + 1):
        start = time.monotonic()
        for i in range(args.seconds):
            time.sleep(max(0, start+i-time.monotonic()))
            row = sample()
            row.update(phase=args.phase, trial=trial, elapsed_seconds=round(time.monotonic()-start,3))
            if (row['controller'] is not None) != (args.phase != 'docker_only'):
                raise RuntimeError('controller state changed during sampling')
            print(json.dumps(row, sort_keys=True), flush=True)
if __name__ == '__main__':
    main()
