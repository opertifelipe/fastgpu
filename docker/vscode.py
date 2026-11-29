#!/usr/bin/env python3
"""Keep VS Code executables local and checkpoint them on the Network Volume."""

import fcntl
import os
from pathlib import Path
import shutil
import signal
import sys
import tarfile
import tempfile
import threading


LOCAL = Path('/var/lib/fastgpu/vscode-server')
STATE = Path('/workspace/.gpu/vscode')
LINK = Path('/home/gpu/.vscode-server')


def excluded(path):
    relative = path.relative_to(LOCAL)
    if relative.parts[0] == 'data':
        return True
    if relative.parts[0] == 'extensions':
        return False
    return (path.name in {'log.txt', 'pid.txt', 'token', 'connection-token.txt'}
            or path.name.endswith(('.log', '.pid', '.sock', '.token')))


def entries():
    for root, directories, files in os.walk(LOCAL):
        directories[:] = sorted(name for name in directories if not excluded(Path(root) / name))
        for name in sorted(directories + files):
            path = Path(root) / name
            if not excluded(path):
                yield path


def backup():
    STATE.mkdir(parents=True, exist_ok=True)
    with (LOCAL.parent / 'vscode-backup.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        signature = []
        for path in entries():
            metadata = path.lstat()
            signature.append((str(path.relative_to(LOCAL)), metadata.st_size,
                              metadata.st_mtime_ns, metadata.st_mode))
        stamp = repr(signature)
        marker = LOCAL.parent / 'vscode-backup.stamp'
        if marker.exists() and marker.read_text() == stamp:
            return
        archive = STATE / 'server.tar'
        temporary = None
        try:
            with tempfile.NamedTemporaryFile(dir=STATE, prefix='.server-', delete=False) as file:
                temporary = Path(file.name)
                with tarfile.open(fileobj=file, mode='w') as output:
                    for path in entries():
                        output.add(path, arcname=str(path.relative_to(LOCAL)), recursive=False)
                file.flush()
                os.fsync(file.fileno())
            os.replace(temporary, archive)
            marker.write_text(stamp)
        finally:
            if temporary is not None:
                temporary.unlink(missing_ok=True)


def initialize():
    STATE.mkdir(parents=True, exist_ok=True)
    if LINK.is_symlink() and LINK.readlink() != LOCAL:
        raise RuntimeError('Custom .vscode-server symlink found; leave it unchanged or move it before migration')
    original = LINK.is_dir() and not LINK.is_symlink()
    data = STATE / 'data'
    if original and (LINK / 'data').is_symlink() and not data.exists():
        target = (LINK / 'data').resolve()
        if target != data:
            data.symlink_to(target, target_is_directory=True)
    if original and (LINK / 'data').exists() and not (LINK / 'data').is_symlink():
        if data.exists():
            raise RuntimeError('Both VS Code data directories exist; merge them before migration')
        (LINK / 'data').rename(data)
        (LINK / 'data').symlink_to(data, target_is_directory=True)
    data.mkdir(exist_ok=True)
    if not LOCAL.exists():
        with tempfile.TemporaryDirectory(dir=LOCAL.parent, prefix='.vscode-restore-') as stage:
            restored = Path(stage) / 'server'
            if original:
                shutil.copytree(LINK, restored, symlinks=True,
                                ignore=lambda directory, names: ['data'] if Path(directory) == LINK else [])
            else:
                restored.mkdir()
                if (STATE / 'server.tar').exists():
                    with tarfile.open(STATE / 'server.tar') as archive:
                        archive.extractall(restored, filter='data')
            (restored / 'data').symlink_to(data, target_is_directory=True)
            restored.rename(LOCAL)
    if original:
        backup()
        preserved = Path(tempfile.mkdtemp(dir=STATE, prefix='legacy-')) / 'server'
        LINK.rename(preserved)
    if not LINK.is_symlink():
        LINK.symlink_to(LOCAL, target_is_directory=True)


def watch():
    stopped = threading.Event()
    for number in (signal.SIGTERM, signal.SIGINT):
        signal.signal(number, lambda *_: stopped.set())
    while True:
        try:
            backup()
        except (OSError, tarfile.TarError) as error:
            print(f'VS Code checkpoint failed; previous archive retained: {error}', file=sys.stderr, flush=True)
        if stopped.is_set():
            return
        stopped.wait(60)


if __name__ == '__main__':
    commands = {'init': initialize, 'backup': backup, 'watch': watch}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        raise SystemExit('Usage: fastgpu-vscode init|backup|watch')
    commands[sys.argv[1]]()
