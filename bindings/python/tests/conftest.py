from pathlib import Path

import kagari as k
import pytest

ROOT = Path(__file__).resolve().parents[3]
SOURCES = ROOT / 'crates/kagari-capi/tests/fixtures'
ARTIFACTS = ROOT / 'target/ffi01'
GENERATED = ROOT / 'target/ffi05/fixtures'
FULL = 'source' in k.capabilities()


def artifact(name):
    return (ARTIFACTS / name).read_bytes()


def source(name):
    return (SOURCES / f'{name}.kgr').read_text(encoding='utf8')


def program(engine, name):
    # FFI01 doesn't ship array, async, callback or Host artifacts. Produce them
    # with the full wheel, then exercise the same inputs on the minimal wheel.
    path = GENERATED / f'{name}.kbc'
    if FULL:
        GENERATED.mkdir(parents=True, exist_ok=True)
        path.write_bytes(engine.export_bytes(source(name)))
    if not path.exists():
        pytest.fail('Run the full wheel suite before the runtime-only suite')
    return engine.load_bytes(path.read_bytes())


@pytest.fixture(scope='module')
def engine():
    return k.EngineBuilder().build()


@pytest.fixture(scope='module')
def values(engine):
    return engine.load_bytes(artifact('values.kbc'))
