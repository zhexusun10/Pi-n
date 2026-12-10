"""Run worker-authored Rust code offline with filesystem access scoped to its trial."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


def run_filtered(case, tree, target, scratch, timeout):
    target.mkdir(parents=True, exist_ok=True)
    scratch.mkdir(parents=True, exist_ok=True)
    home = Path.home()
    rustup = Path(os.getenv('RUSTUP_HOME', home / '.rustup')).resolve()
    cargo = Path(os.getenv('CARGO_HOME', home / '.cargo')).resolve()
    quote = lambda p: json.dumps(str(p))
    reads = [tree.resolve(), target.resolve(), scratch.resolve(), rustup, cargo / 'bin', cargo / 'registry', cargo / 'git']
    writes = [target.resolve(), scratch.resolve()]
    dep_locks = ['.package-cache', '.package-cache-mutate', '.global-cache']
    profile = '\n'.join(['(version 1)', '(allow default)', '(deny network*)',
        f'(deny file-read* (subpath {quote(home)}))', '(deny file-read* (subpath "/private/tmp"))',
        *[f'(allow file-read* (subpath {quote(p)}))' for p in reads],
        '(allow file-read-metadata)', '(deny file-write*)',
        *[f'(allow file-write* (subpath {quote(p)}))' for p in writes],
        *[f'(allow file-read* file-write* (literal {quote(cargo / name)}))' for name in dep_locks],
        '(allow file-write* (literal "/dev/null"))'])
    # Runtime strips ambient Git overrides. Use an isolated global config even for its executable probe.
    gitbin = scratch / 'bin'
    gitbin.mkdir(exist_ok=True)
    shim = gitbin / 'git'
    shim.write_text('#!/bin/sh\nexport GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\nexec /opt/homebrew/bin/git "$@"\n')
    shim.chmod(0o700)
    env = {'PATH': f'{gitbin}:{cargo}/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin', 'HOME': str(home),
           'TMPDIR': str(scratch.resolve()), 'CARGO_HOME': str(cargo), 'RUSTUP_HOME': str(rustup),
           'CARGO_TARGET_DIR': str(target.resolve()), 'CARGO_BUILD_JOBS': '3',
           'GIT_CONFIG_GLOBAL': '/dev/null', 'XDG_CONFIG_HOME': str(scratch.resolve()), 'GIT_CONFIG_NOSYSTEM': '1',
           'PI_N_TRUSTED_GIT': str(shim)}
    return subprocess.run(['/usr/bin/sandbox-exec', '-p', profile, shutil.which('cargo'), 'test', '--locked',
        '--offline', '--manifest-path', 'backend/Cargo.toml', '--no-default-features', '--features', 'fixture', '--lib',
        case, '--', '--test-threads=1'], cwd=tree, env=env, capture_output=True, text=True, timeout=timeout)


if __name__ == '__main__':
    case = sys.argv[1]
    assert re.fullmatch(r'[a-zA-Z0-9_:]{4,120}', case)
    job = Path.cwd().parent
    result = run_filtered(case, Path.cwd(), job / 'target', job / 'tmp', 165)
    print((result.stdout + result.stderr)[-11000:])
    sys.exit(result.returncode)
