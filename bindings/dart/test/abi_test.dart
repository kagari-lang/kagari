import 'dart:ffi';
import 'dart:io';

import 'package:kagari/kagari.dart';
import 'package:kagari/src/abi.dart' as c;
import 'package:test/test.dart';

import '../tool/generate.dart' as gen;

void main() {
  test('every C declaration is generated and current', () {
    final header = gen.Header();
    final generated = header.generate(gen.header.readAsStringSync());
    expect(header.exports, hasLength(89));
    expect(header.constants, hasLength(61));
    expect(header.layouts, hasLength(11));
    expect(header.callbacks, hasLength(9));
    expect(
      gen.output.readAsStringSync().replaceAll('\r\n', '\n'),
      generated,
      reason: 'Run dart run tool/generate.dart',
    );
  });
  test('64-bit record and union sizes', () {
    expect(
      [
        sizeOf<c.KagariRoot>(),
        sizeOf<c.KagariSlice>(),
        sizeOf<c.KagariPayload>(),
        sizeOf<c.KagariVal>(),
        sizeOf<c.KagariRuntimeLimits>(),
        sizeOf<c.KagariSignatureDesc>(),
        sizeOf<c.KagariFnDesc>(),
        sizeOf<c.KagariHostMethodDesc>(),
        sizeOf<c.KagariFieldDesc>(),
        sizeOf<c.KagariHostTypeDesc>(),
        sizeOf<c.KagariModuleIdentity>(),
      ],
      [16, 16, 16, 24, 16, 24, 64, 72, 56, 32, 32],
    );
  });
  test('exact callback types, including struct by value', () {
    expect(c.KagariArrayVisitor, equals(_Visitor));
    expect(c.KagariDropFn, equals(_Notify));
    expect(c.KagariWakeFn, equals(_Notify));
    expect(c.KagariHostFn, equals(_Sync));
    expect(c.KagariAsyncHostFn, equals(_Async));
    expect(c.KagariHostMethodFn, equals(_Method));
    expect(c.KagariHostGetFn, equals(_Get));
    expect(c.KagariHostPrepareFn, equals(_Prepare));
    expect(c.KagariHostCommitFn, equals(_Commit));
  });
  test('resolve all exports by explicit path and environment', () {
    final lib = KagariLibrary.open(Platform.environment['KAGARI_CAPI_LIB']!);
    expect(lib.abiVersion, 1);
    expect(KagariLibrary.instance.capabilities, lib.capabilities);
    expect(lib.capabilities, lib.has(KagariLibrary.source) ? 15 : 0);
    KagariEngine.build(
      (b) {},
      library: lib,
    ).use((e) => expect(e.isDisposed, isFalse));
  });
}

typedef _P = Pointer<Void>;
typedef _V = Pointer<c.KagariVal>;
typedef _E = Pointer<Pointer<c.KagariError>>;
typedef _Visitor = Uint32 Function(_P, _P, _P, Size);
typedef _Notify = Void Function(_P);
typedef _Sync = Uint32 Function(
  _P,
  Pointer<c.KagariNativeCtx>,
  _V,
  Size,
  _V,
  _E,
);
typedef _Async = Uint32 Function(
  _P,
  _V,
  Size,
  Pointer<c.KagariCancel>,
  Pointer<c.KagariCompleter>,
  _E,
);
typedef _Method = Uint32 Function(_P, _V, Size, _V);
typedef _Get = Uint32 Function(_P, _V);
typedef _Prepare = Uint32 Function(_P, c.KagariVal, Pointer<_P>);
typedef _Commit = Void Function(_P, _P);
