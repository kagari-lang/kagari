# Kagari for Dart and Flutter

Use `package:kagari/kagari.dart` on a 64-bit Dart VM or native AOT runtime.
This package calls `kagari.h` directly. It does not include a native library or
support Flutter Web. See `example/smoke.dart` for a host with synchronous,
Host-object and asynchronous providers.

`KagariLibrary.open(path)` loads an explicit library. Pass it as `library:`
when building an engine or creating a cancellation token. The default instance
uses `KAGARI_CAPI_LIB` or the platform library name. On iOS, link and retain
all 89 C exports in the application and use process lookup. For Android supply
`libkagari_capi.so` for each packaged ABI. Use interpreter-only mobile builds
with `--no-default-features --features stdlib,cancellation`.

Keep all handles and provider calls on the owning isolate. Use `dispose()`,
`use()` or `useAsync()` rather than waiting for finalization. An actor releases
all remaining roots and task handles on disposal. A callback argument is
borrowed: use `ctx.retain` to keep a string or closure. `registerHost` lends
exclusive access until removal or actor teardown; disposing a registration
or proxy is not revocation. Shared methods, getters and preparation are
read-only. A setter or commit must not throw or reenter the actor.

`callAsync` schedules the driver and owns its one-shot waker. Supply `timeout:`
or trigger its `KagariCancel` to cancel native work, not just the Dart wait.
Use a separate isolate for a long synchronous call; timers cannot interrupt
a blocked event loop. A `withSlice` visitor must finish synchronously; keep
only a `toTypedList()` copy. Unsigned 64-bit values use `BigInt` or
`KagariU64`; `KagariU64.fromBits(-1).value` is 18446744073709551615.

## Local verification

Build and preserve separate full and minimal libraries from the repository
root. The second Cargo build replaces the default build artifact. On Windows
using PowerShell:

```powershell
New-Item -Force -ItemType Directory target/ffi09/full, target/ffi09/minimal
cargo build --locked -p kagari-capi --features source,jit,stdlib,cancellation
Copy-Item target/debug/kagari_capi.dll target/ffi09/full/
cargo build --locked -p kagari-capi --no-default-features
Copy-Item target/debug/kagari_capi.dll target/ffi09/minimal/
```

From `bindings/dart/`, run the following. The test-only producer uses the
workspace SDK to export fresh bytecode because the C ABI has no bytecode
writer. Neither the Dart library nor the smoke executable links that SDK.

```powershell
dart pub get
dart run tool/prepare.dart
dart format --output=none --set-exit-if-changed .
dart analyze --fatal-infos
dart compile exe example/smoke.dart -o ../../target/ffi09/dart-smoke.exe
foreach ($profile in 'full','minimal') {
  $env:KAGARI_CAPI_LIB = (Resolve-Path "../../target/ffi09/$profile/kagari_capi.dll").Path
  dart test
  ../../target/ffi09/dart-smoke.exe
}
```

`dart test` checks the generated bindings against the C header. After an
intentional ABI change, run `dart run tool/generate.dart` and review the diff.
