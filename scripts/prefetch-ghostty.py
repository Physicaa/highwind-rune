#!/usr/bin/env python3
"""Fetch the Ghostty source and its Zig packages before Cargo builds, retrying network blips.

`ghostty-vt-sys` runs `zig build` from its build script, which downloads the Ghostty source
tarball and then Ghostty's Zig packages (several hosts, Codeberg among them) once, without
retries, after Cargo has already spent minutes compiling. One reset connection fails the job.
This does the same downloads first, each with bounded retries and backoff:

  1. Read the pinned source from `ghostty-vt-sys`'s own `GHOSTTY.lock`, found through
     `cargo metadata --locked`, so a bump of `ghostty-vt` needs no change here.
  2. Download that tarball (or reuse an earlier download whose sha256 still matches), check
     its sha256 against the lock, and extract it into a fresh directory.
  3. Run Zig in that tree with `ZIG_GLOBAL_CACHE_DIR` set, so every package the build needs
     lands in `$ZIG_GLOBAL_CACHE_DIR/p`. Zig checks each package against the hash in
     `build.zig.zon` as it fetches it, and again whenever it unpacks it from that cache.
  4. Hand both to later steps through `$GITHUB_ENV`: `GHOSTTY_SOURCE_DIR` (which the build
     script copies instead of downloading) and `ZIG_GLOBAL_CACHE_DIR`.

`--fetch vt` (the default) fetches what the build script's `zig build` needs on this host:
it lists the build's steps with the `-D` options the build script passes, which makes Zig
fetch the lazy packages that configuration asks for (about 7 MB). `--fetch all` runs
`zig build --fetch=all` instead, every package Ghostty names (about 106 MB from more hosts).

Standard library only; runs on Linux, macOS and Windows (from Git Bash or PowerShell).

    python3 scripts/prefetch-ghostty.py --work-dir "$RUNNER_TEMP/ghostty-prefetch" \\
        --zig-cache "$RUNNER_TEMP/zig-global-cache"

`--fresh-cache` refuses a Zig cache that already has anything in it, for release builds.
"""
import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path, PurePosixPath, PureWindowsPath
import re
import shutil
import subprocess
import sys
import tarfile
import time
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
LOCK_FIELDS = ('commit', 'version', 'url', 'sha256', 'root')
DOWNLOAD_TIMEOUT = 300
ZIG_TIMEOUT = 900


class Transient(Exception):
    """A failure worth another attempt: a network error or a failed Zig fetch."""


class Fatal(Exception):
    """A failure no retry can fix: a hash mismatch, a hostile archive, a bad lock file."""


def parse_lock(text):
    """The fields of a GHOSTTY.lock, parsed as the build script parses them."""
    fields = {}
    for line in text.splitlines():
        if line.lstrip().startswith('#') or '=' not in line:
            continue
        key, value = line.split('=', 1)
        fields.setdefault(key.strip(), value.strip())
    missing = [name for name in LOCK_FIELDS if not fields.get(name)]
    if missing:
        raise Fatal(f'GHOSTTY.lock has no {", ".join(missing)}')
    if not re.fullmatch(r'[0-9a-f]{64}', fields['sha256']):
        raise Fatal(f'GHOSTTY.lock has an invalid sha256: {fields["sha256"]!r}')
    if not fields['url'].startswith('https://'):
        raise Fatal(f'GHOSTTY.lock url is not https: {fields["url"]!r}')
    root = PurePosixPath(fields['root'])
    if root.is_absolute() or len(root.parts) != 1 or root.parts[0] in ('.', '..'):
        raise Fatal(f'GHOSTTY.lock root is not a single directory name: {fields["root"]!r}')
    return {name: fields[name] for name in LOCK_FIELDS}


def find_crate(metadata):
    """The ghostty-vt-sys package directory named by `cargo metadata` output."""
    for package in json.loads(metadata)['packages']:
        if package['name'] == 'ghostty-vt-sys':
            return Path(package['manifest_path']).parent
    raise Fatal('cargo metadata lists no ghostty-vt-sys package')


def locate_crate():
    output = subprocess.run(
        ['cargo', 'metadata', '--locked', '--format-version', '1'],
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
    return find_crate(output)


def define_options(build_rs):
    """The literal `-D` options the build script passes to `zig build`.

    Formatted ones (target, CPU, version string) are left out: Zig's native target is the
    build's target on CI, and the others do not change which packages are needed.
    """
    options = re.findall(r'\.arg\("(-D[^"]+)"\)', build_rs)
    if '-Demit-lib-vt' not in options:
        raise Fatal('the ghostty-vt-sys build script no longer passes -Demit-lib-vt; '
                    'update define_options in scripts/prefetch-ghostty.py')
    return options


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as file:
        for chunk in iter(lambda: file.read(1 << 20), b''):
            digest.update(chunk)
    return digest.hexdigest()


def retry(action, attempts, delay, what, sleep=time.sleep, log=print):
    """Run `action` up to `attempts` times, waiting delay, 3 * delay, ... between tries.

    Only `Transient` failures are retried; anything else propagates at once.
    """
    for attempt in range(1, attempts + 1):
        try:
            return action()
        except Transient as error:
            if attempt == attempts:
                raise Fatal(f'{what} failed after {attempts} attempts: {error}') from error
            wait = delay * 3 ** (attempt - 1)
            log(f'{what} failed (attempt {attempt} of {attempts}): {error}; '
                f'retrying in {wait:g}s', flush=True)
            sleep(wait)
    raise Fatal(f'{what}: no attempts')


def download(url, destination):
    """Download `url` to `destination`, raising `Transient` on any network failure.

    curl is preferred where it is on PATH: on Windows that is Git's own curl, whose TLS
    accepts the host's certificate chain where the system stack has refused it.
    """
    curl = shutil.which('curl')
    if curl:
        result = subprocess.run(
            [curl, '--proto', '=https', '--tlsv1.2', '--fail', '--silent', '--show-error',
             '--location', '--connect-timeout', '30', '--max-time', str(DOWNLOAD_TIMEOUT),
             '--output', str(destination), url],
            stderr=subprocess.PIPE,
            text=True,
        )
        if result.returncode != 0:
            raise Transient(f'curl exited {result.returncode}: {result.stderr.strip()}')
        return
    try:
        with urllib.request.urlopen(url, timeout=DOWNLOAD_TIMEOUT) as response:
            with open(destination, 'wb') as file:
                shutil.copyfileobj(response, file)
            expected = response.headers.get('Content-Length') if response.headers else None
            if expected is not None and expected.strip().isdecimal():
                actual = destination.stat().st_size
                if actual != int(expected.strip()):
                    raise Transient(
                        f'truncated download: got {actual} of {expected.strip()} bytes'
                    )
    # URLError, HTTPError, timeouts and resets are OSErrors; a stream cut short
    # (IncompleteRead) is an HTTPException.
    except (OSError, http.client.HTTPException) as error:
        raise Transient(str(error) or type(error).__name__) from error


def fetch_tarball(lock, work_dir, attempts, delay, fetch=download, sleep=time.sleep):
    """The verified source tarball in `work_dir`, downloaded only if no match is there."""
    tarball = work_dir / f'ghostty-{lock["sha256"][:16]}.tar.gz'
    if tarball.is_file():
        if sha256_file(tarball) == lock['sha256']:
            print(f'reusing verified {tarball}', flush=True)
            return tarball
        tarball.unlink()
    partial = tarball.with_name(tarball.name + '.part')

    def attempt():
        if partial.exists():
            partial.unlink()
        try:
            fetch(lock['url'], partial)
        except Transient:
            partial.unlink(missing_ok=True)
            raise
        actual = sha256_file(partial)
        if actual != lock['sha256']:
            partial.unlink()
            raise Fatal(f'{lock["url"]} has sha256 {actual}, GHOSTTY.lock pins {lock["sha256"]}')

    retry(attempt, attempts, delay, f'downloading {lock["url"]}', sleep=sleep)
    os.replace(partial, tarball)
    return tarball


def entry_parts(name, root):
    """The path components of a tarball entry below `root`, or `Fatal`.

    Names are checked raw on every platform as Windows would read them too: a backslash, a
    drive (`C:`) or any other colon, `.`, `..`, empty segment or leading `/` is refused.
    """
    if '\\' in name:
        raise Fatal(f'tarball entry {name!r} has a backslash')
    if not name or name.startswith('/'):
        raise Fatal(f'tarball entry {name!r} is outside {root}/')
    raw_parts = name.removesuffix('/').split('/')
    if not raw_parts or raw_parts[0] != root:
        raise Fatal(f'tarball entry {name!r} is outside {root}/')
    for part in raw_parts:
        if not part or part in ('.', '..') or ':' in part or PureWindowsPath(part).drive:
            raise Fatal(f'tarball entry {name!r} is outside {root}/')
    return tuple(raw_parts[1:])


def extract(tarball, root, destination):
    """Extract the tarball's `root` directory into a fresh `destination`.

    Only regular files and directories under `root` are accepted: Ghostty's source tarball
    has nothing else, and anything else (links, devices, paths outside it) is refused.
    """
    if destination.exists():
        shutil.rmtree(destination)
    destination.mkdir(parents=True)
    inside = destination.resolve()
    with tarfile.open(tarball, 'r:gz') as archive:
        for member in archive:
            relative = entry_parts(member.name, root)
            if not (member.isfile() or member.isdir()):
                raise Fatal(f'tarball entry {member.name!r} is not a file or directory')
            if not relative:
                continue
            target = destination.joinpath(*relative)
            resolved = target.resolve()
            if os.path.commonpath([inside, resolved]) != str(inside):
                raise Fatal(f'tarball entry {member.name!r} is outside {root}/')
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            source = archive.extractfile(member)
            with source, open(target, 'wb') as file:
                shutil.copyfileobj(source, file)
            if member.mode & 0o111:
                target.chmod(0o755)
    if not (destination / 'build.zig').is_file():
        raise Fatal(f'{tarball} has no {root}/build.zig')


def zig_command(zig, mode, options):
    if mode == 'all':
        return [zig, 'build', '--fetch=all']
    return [zig, 'build', '--list-steps', *options]


def fetch_packages(command, source, zig_cache, attempts, delay, run=subprocess.run,
                   sleep=time.sleep):
    env = dict(os.environ, ZIG_GLOBAL_CACHE_DIR=str(zig_cache))

    def attempt():
        try:
            result = run(command, cwd=source, env=env, stdout=subprocess.DEVNULL,
                         timeout=ZIG_TIMEOUT)
        except subprocess.TimeoutExpired as error:
            raise Transient(f'timed out after {ZIG_TIMEOUT}s') from error
        if result.returncode != 0:
            raise Transient(f'{" ".join(command)} exited {result.returncode}')

    retry(attempt, attempts, delay, 'fetching Zig packages', sleep=sleep)


def export(path, variables):
    """Append NAME=value lines for later GitHub Actions steps."""
    with open(path, 'a', encoding='utf-8') as file:
        for name, value in variables.items():
            if '\n' in value or '\r' in value:
                raise Fatal(f'{name} contains a line break')
            file.write(f'{name}={value}\n')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split('\n', 1)[0])
    runner_temp = os.environ.get('RUNNER_TEMP')
    parser.add_argument('--work-dir', type=Path,
                        default=Path(runner_temp) / 'ghostty-prefetch' if runner_temp else None,
                        help='where the tarball and source go (default: $RUNNER_TEMP/ghostty-prefetch)')
    parser.add_argument('--zig-cache', type=Path,
                        default=os.environ.get('ZIG_GLOBAL_CACHE_DIR'),
                        help='the Zig global cache to fill (default: $ZIG_GLOBAL_CACHE_DIR)')
    parser.add_argument('--fresh-cache', action='store_true',
                        help='refuse a Zig cache that already has anything in it')
    parser.add_argument('--fetch', choices=('vt', 'all'), default='vt',
                        help="which Zig packages: the VT build's (default) or every one")
    parser.add_argument('--lock', type=Path,
                        help="a GHOSTTY.lock to use instead of ghostty-vt-sys's own")
    parser.add_argument('--attempts', type=int, default=4)
    parser.add_argument('--retry-delay', type=float, default=5.0,
                        help='seconds before the second attempt; tripled after each')
    parser.add_argument('--github-env', default=os.environ.get('GITHUB_ENV'),
                        help='file to append GHOSTTY_SOURCE_DIR and ZIG_GLOBAL_CACHE_DIR to '
                        '(default: $GITHUB_ENV)')
    args = parser.parse_args(argv)
    if args.work_dir is None:
        parser.error('--work-dir is required outside GitHub Actions')
    if args.zig_cache is None:
        parser.error('--zig-cache or ZIG_GLOBAL_CACHE_DIR is required')
    if args.attempts < 1:
        parser.error('--attempts must be at least 1')

    try:
        crate = args.lock.parent if args.lock else locate_crate()
        lock = parse_lock((args.lock or crate / 'GHOSTTY.lock').read_text(encoding='utf-8'))
        options = define_options((crate / 'build.rs').read_text(encoding='utf-8')) \
            if args.fetch == 'vt' else []

        work_dir = Path(os.path.abspath(args.work_dir))
        zig_cache = Path(os.path.abspath(args.zig_cache))
        if args.fresh_cache and zig_cache.exists() and any(zig_cache.iterdir()):
            raise Fatal(f'--fresh-cache: {zig_cache} is not empty')
        work_dir.mkdir(parents=True, exist_ok=True)
        zig_cache.mkdir(parents=True, exist_ok=True)

        print(f'Ghostty {lock["version"]} from {lock["url"]}', flush=True)
        tarball = fetch_tarball(lock, work_dir, args.attempts, args.retry_delay)
        source = work_dir / 'ghostty-src'
        extract(tarball, lock['root'], source)

        zig = os.environ.get('ZIG', 'zig')
        version = subprocess.run([zig, 'version'], check=True, stdout=subprocess.PIPE,
                                 text=True).stdout.strip()
        command = zig_command(zig, args.fetch, options)
        print(f'zig {version}: {" ".join(command)} with ZIG_GLOBAL_CACHE_DIR={zig_cache}',
              flush=True)
        fetch_packages(command, source, zig_cache, args.attempts, args.retry_delay)
        packages = sorted(p.name for p in (zig_cache / 'p').glob('*.tar.gz'))
        print(f'{len(packages)} Zig packages in {zig_cache / "p"}', flush=True)

        variables = {'GHOSTTY_SOURCE_DIR': str(source), 'ZIG_GLOBAL_CACHE_DIR': str(zig_cache)}
        for name, value in variables.items():
            print(f'{name}={value}')
        if args.github_env:
            export(args.github_env, variables)
    except Fatal as error:
        print(f'prefetch-ghostty: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
