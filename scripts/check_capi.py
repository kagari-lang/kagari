"""Verify the generated header, exported ABI and external C11 host against real artifacts."""

import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
CRATE = Path('crates/kagari-capi')
BUILD = Path('target/debug')
DATA = Path('target/ffi01')
WINDOWS = sys.platform == 'win32'
MAC = sys.platform == 'darwin'
DLL = BUILD / ('kagari_capi.dll' if WINDOWS else 'libkagari_capi.dylib' if MAC else 'libkagari_capi.so')
ARCHIVE = BUILD / ('kagari_capi.lib' if WINDOWS else 'libkagari_capi.a')


def run(*args, capture=False, timeout=600):
    result = subprocess.run(args, cwd=ROOT, text=True, errors='replace', timeout=timeout,
                            stdout=subprocess.PIPE if capture else None,
                            stderr=subprocess.STDOUT if capture else None)
    if result.returncode and capture:
        print(result.stdout, file=sys.stderr)
    result.check_returncode()
    return result.stdout


def msvc_environment():
    if shutil.which('cl') and shutil.which('dumpbin'):
        return
    vswhere = Path(os.environ['ProgramFiles(x86)']) / 'Microsoft Visual Studio/Installer/vswhere.exe'
    setup = run(vswhere, '-latest', '-products', '*', '-requires',
                'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-find',
                'VC/Auxiliary/Build/vcvars64.bat', capture=True).strip()
    if not setup:
        raise SystemExit('Run in a Visual Studio x64 developer prompt')
    output = run('cmd.exe', '/d', '/c', 'call', setup, '&&', 'set', capture=True)
    for line in output.splitlines():
        key, sep, value = line.partition('=')
        if key and sep and key.upper() in {'PATH', 'INCLUDE', 'LIB', 'LIBPATH'}:
            os.environ[key] = value


def header():
    generated = DATA / 'kagari.h'
    run('cbindgen', '--config', CRATE / 'cbindgen.toml', '--crate', 'kagari-capi',
        '--output', generated)
    text = generated.read_text(encoding='utf-8')
    if text != (CRATE / 'include/kagari.h').read_text(encoding='utf-8'):
        raise SystemExit('Stale include/kagari.h: regenerate with cbindgen 0.29.4')
    names = set(re.findall(r'\b(kagari_\w+)\s*\(', text))
    if not names:
        raise SystemExit('No C function declarations found')
    print(f'Generated header matches ({len(names)} functions)', flush=True)
    return names


def exports():
    if WINDOWS:
        table = run('dumpbin', '/nologo', '/exports', DLL, capture=True)
        names = re.findall(r'^\s*\d+\s+[0-9A-F]+\s+[0-9A-F]+\s+(\S+)', table, re.M)
        if not re.search(rf'\b{len(names)} number of functions', table):
            raise SystemExit('Unexpected unnamed or unrecognized PE exports')
        return set(names)
    flags = ['-gU'] if MAC else ['-D', '--defined-only']
    names = [line.split()[-1] for line in run('nm', *flags, DLL, capture=True).splitlines() if line.strip()]
    return {name.removeprefix('_') if MAC else name for name in names}


def harness(caps, *, poison=False, static_libs=None):
    static = static_libs is not None
    label = 'static' if static else 'poison' if poison else 'dynamic'
    exe = BUILD / (f'ffi01-{label}' + ('.exe' if WINDOWS else ''))
    flags = [f'-DKAGARI_EXPECT_CAPS={caps}', f'-I{CRATE}/include']
    if poison:
        flags.append('-DKAGARI_TEST_PANIC')
    source = CRATE / 'tests/ffi01.c'
    if WINDOWS:
        lib = ARCHIVE if static else DLL.with_suffix('.dll.lib')
        run('cl', '/nologo', '/std:c11', '/MD', '/W3', '/WX', *flags, source,
            f'/Fo{DATA}/host.obj', f'/Fe{exe}', '/link', lib, *(static_libs or []))
    else:
        libs = [ARCHIVE, *static_libs] if static else [DLL.resolve(), f'-Wl,-rpath,{BUILD.resolve()}']
        run(os.environ.get('CC', 'cc'), '-std=c11', '-Wall', '-Wextra', '-Werror',
            '-pthread', *flags, source, *libs, '-o', exe)
    print(f'C11 {label} (expected capabilities: {caps:#x})', flush=True)
    run(exe, timeout=60)


def main():
    (ROOT / DATA / '.kagari-host').mkdir(parents=True, exist_ok=True)
    if WINDOWS:
        msvc_environment()
    expected = header()
    run('cargo', 'test', '--locked', '-q', '-p', 'kagari', '--test', 'capi_artifacts',
        '--', '--ignored', '--exact', 'produce')
    base = ['--locked', '-p', 'kagari-capi', '--lib', '--no-default-features']
    # Never leave the panic probe in the production library, even on test failure.
    try:
        run('cargo', 'rustc', *base, '--', '--cfg', 'kagari_capi_test')
        harness(0, poison=True)
    finally:
        run('cargo', 'build', *base)
    for features, caps in [('', 0), ('jit,stdlib', 6), ('source,jit,stdlib', 7),
                           ('source,jit,stdlib,cancellation', 15)]:
        if features:
            run('cargo', 'build', *base, '--features', features)
        else:
            # Use the toolchain's own ordered platform library list for static hosts.
            output = run('cargo', 'rustc', *base, '--', '--print', 'native-static-libs', capture=True)
            libs = re.search(r'native-static-libs: (.*)', output)
            if not libs:
                raise SystemExit('rustc did not report native static libraries')
            harness(caps, static_libs=libs[1].split())
        actual = exports()
        if actual != expected:
            raise SystemExit(f'Unexpected exports: {actual - expected}; missing: {expected - actual}')
        print(f'{features or "minimal"}: {len(actual)} exports match the header', flush=True)
        harness(caps)


if __name__ == '__main__':
    main()
