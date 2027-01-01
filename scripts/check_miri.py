"""Run the portable Runtime Miri contracts and require evidence for each filter."""

import os
import subprocess
import tempfile
from collections import Counter
from pathlib import Path


CARGO = ("cargo", "+nightly-2026-10-22")
RUNTIME_TEST = ("--locked", "-p", "kagari-runtime", "--lib")
FIXTURES = (
    (
        "host-loans.kbc",
        "KAGARI_MIRI_HOST_LOANS",
        "api::engine::tests::installed_native_host_loans_admit_before_callback_and_release_without_rollback",
    ),
    (
        "record.kbc",
        "KAGARI_MIRI_RECORD",
        "vm::conversion::tests::recursive_record_rejects_back_edges_without_rejecting_shared_children",
    ),
    (
        "native-policy.kbc",
        "KAGARI_MIRI_NATIVE_POLICY",
        "vm::tests::native::policy::traced_native_edit_roots_the_displaced_sole_edge_across_collection",
    ),
)
FILTERS = (
    "heap::tests",
    "heap::storage::native::tests",
    "heap::arrays::tests",
    "native::binding::callback::slices::tests",
    "native::shared::tests",
    "traced_native_edit_roots",
    "native_reentry_rebases",
    "vm::native::buffer::tests",
    "vm::native::guard::tests",
    "vm::conversion",
    "host::tests",
    "installed_native_host_loans",
    "vm::scratch",
    "task::tests",
    "vm::tests::jit_roots",
    "vm::jit::projection",
)


def stage_fixtures() -> dict[str, str]:
    target = Path("target").resolve()
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="miri-fixtures-", dir=target) as directory:
        subprocess.run(
            [*CARGO, "test", *RUNTIME_TEST, "--", "--exact", *(test for _, _, test in FIXTURES)],
            env={**os.environ, "KAGARI_MIRI_FIXTURES": directory},
            check=True,
        )
        staged = {
            variable: (Path(directory) / filename).read_bytes().hex()
            for filename, variable, _ in FIXTURES
        }
    return {**os.environ, **staged, "KAGARI_MIRI_STAGED": "1"}


def main() -> int:
    command = [
        *CARGO,
        "miri",
        "test",
        *RUNTIME_TEST,
        "--target",
        "x86_64-unknown-linux-gnu",
        "--",
        "--format",
        "pretty",
        *FILTERS,
    ]
    passed = Counter()
    with subprocess.Popen(
        command, env=stage_fixtures(), stdout=subprocess.PIPE, text=True
    ) as process:
        for line in process.stdout:
            print(line, end="", flush=True)
            if line.startswith("test ") and line.rstrip().endswith(" ... ok"):
                name = line.split()[1]
                passed.update(f for f in FILTERS if f in name)
        status = process.wait()
    for name in FILTERS:
        print(f"{name}: {passed[name]} passed", flush=True)
    return status or int(any(passed[name] == 0 for name in FILTERS))


if __name__ == "__main__":
    raise SystemExit(main())
