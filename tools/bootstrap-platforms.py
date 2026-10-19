#!/usr/bin/env python3
"""Pinned, local-only Windows/Android development tools (D25); no system install."""
import argparse
import concurrent.futures
import hashlib
import json
import os
import pathlib
import shutil
import stat
import tarfile
import tempfile
import urllib.request
import zipfile

BASE = pathlib.Path(__file__).resolve().parent / '.platforms'
GOOGLE = 'https://dl.google.com/android/repository/'
ARTIFACTS = [
    ('platforms/android-36', GOOGLE+'platform-36_r02.zip', 'sha1', '2c1a80dd4d9f7d0e6dd336ec603d9b5c55a6f576'),
    ('build-tools/36.0.0', GOOGLE+'build-tools_r36_linux.zip', 'sha1', 'b0b6376977657e8ad9b969bacf4093601da2c6fb'),
    ('platform-tools', GOOGLE+'platform-tools_r37.0.1-linux.zip', 'sha1', '477254aa5f903c15cf51001717bdf347fb6b53e0'),
    ('ndk/28.2.13676358', GOOGLE+'android-ndk-r28c-linux.zip', 'sha1', 'a7b54a5de87fecd125a17d54f73c446199e72a64'),
    ('gradle', 'https://downloads.gradle.org/distributions/gradle-9.6.0-bin.zip', 'sha256', 'bbaeb2fef8710818cf0e261201dab964c572f92b942812df0c3620d62a529a01'),
    ('jdk-21', 'https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.12.1%2B1/OpenJDK21U-jdk_x64_linux_hotspot_21.0.12.1_1.tar.gz', 'sha256', 'ce79869e1307ed8ee1e2baa86a412b1eb5b75d10a01006d788a6f968bcfaee94'),
    ('llvm-mingw', 'https://github.com/mstorsjo/llvm-mingw/releases/download/20261006/llvm-mingw-20261006-ucrt-ubuntu-22.04-x86_64.tar.xz', 'sha256', '5f9c6ed95b2d4bdb2869a488c5fd5857fbdabcf288a0aa3eb1da43f6a08d8ab4'),
]

def checked_download(url, algorithm, expected):
    cache = BASE / 'downloads' / url.rsplit('/', 1)[-1]
    cache.parent.mkdir(parents=True, exist_ok=True)
    if not cache.exists():
        partial = cache.with_suffix(cache.suffix+'.partial')
        with urllib.request.urlopen(url, timeout=120) as response, partial.open('wb') as out:
            shutil.copyfileobj(response, out, length=1024*1024)
        partial.replace(cache)
    digest = hashlib.new(algorithm)
    with cache.open('rb') as data:
        while block := data.read(1024*1024):
            digest.update(block)
    if digest.hexdigest() != expected:
        raise ValueError('Archive checksum mismatch: '+cache.name)
    return cache

def unpack(archive, destination):
    if destination.exists():
        return
    with tempfile.TemporaryDirectory(prefix='unpack-', dir=BASE) as temporary:
        root = pathlib.Path(temporary)
        if archive.name.endswith('.zip'):
            links = []
            with zipfile.ZipFile(archive) as package:
                for entry in package.infolist():
                    target = root / entry.filename
                    if not target.resolve().is_relative_to(root):
                        raise ValueError('Archive path escaped extraction root')
                    mode = entry.external_attr >> 16
                    if stat.S_ISLNK(mode):
                        link = package.read(entry).decode('utf-8')
                        if not (target.parent/link).resolve().is_relative_to(root):
                            raise ValueError('Archive symlink escaped extraction root')
                        links.append((target, link))
                    elif entry.is_dir():
                        target.mkdir(parents=True, exist_ok=True)
                    else:
                        target.parent.mkdir(parents=True, exist_ok=True)
                        with package.open(entry) as data, target.open('wb') as out:
                            shutil.copyfileobj(data, out)
                        target.chmod((mode & 0o777) or 0o644)
                for target, link in links:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.symlink_to(link)
        else:
            with tarfile.open(archive) as package:
                package.extractall(root, filter='data')
        children = list(root.iterdir())
        if len(children) != 1 or not children[0].is_dir():
            raise ValueError('Expected one top-level archive directory')
        destination.parent.mkdir(parents=True, exist_ok=True)
        children[0].rename(destination)

def install(row):
    name, url, algorithm, checksum = row
    archive = checked_download(url, algorithm, checksum)
    destination = BASE/name if name in ('gradle', 'jdk-21', 'llvm-mingw') else BASE/'sdk'/name
    unpack(archive, destination)
    print('Ready: '+name, flush=True)

if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--install', action='store_true')
    args = parser.parse_args()
    if args.install:
        BASE.mkdir(parents=True, exist_ok=True)
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as workers:
            list(workers.map(install, ARTIFACTS))
        (BASE/'provenance.json').write_text(json.dumps(ARTIFACTS, indent=2)+'\n')
    else:
        print(json.dumps(ARTIFACTS, indent=2))
