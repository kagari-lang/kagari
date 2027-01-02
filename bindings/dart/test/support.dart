import 'dart:io';
import 'dart:typed_data';

import 'package:kagari/kagari.dart';
import 'package:test/test.dart';

typedef K = KagariType;
typedef E = KagariErrorKind;
final full = KagariLibrary.instance.has(KagariLibrary.source);
final integer = KagariSignature([K.i32], K.i32);
final text = KagariSignature([K.string], K.string);
const limits = KagariLimits(maxStackBytes: 8 << 20, maxHeapBytes: 64 << 20);
const fixtures = '../../crates/kagari-capi/tests/fixtures';
String source(String name) => File('$fixtures/$name.kgr').readAsStringSync();
Uint8List artifact(String name) =>
    File('../../target/ffi01/$name').readAsBytesSync();
Uint8List extra(String name) =>
    File('../../target/ffi09/fixtures/$name.kbc').readAsBytesSync();
T own<T extends KagariResource>(T resource) {
  addTearDown(resource.dispose);
  return resource;
}

KagariEngine engine() => own(
  KagariEngine.build(
    (b) => b
      ..limits = limits
      ..requirePatchSupport = true,
  ),
);
KagariProgram load(String name) =>
    own(engine().loadBytes(artifact('$name.kbc')));
KagariCancel stopped() => own(KagariCancel()..trigger());
Matcher failure(E kind) => isA<KagariException>()
    .having((e) => e.kind, 'kind', kind)
    .having((e) => e.message, 'message', isNotEmpty);
void rejected(E kind, void Function() body) =>
    expect(body, throwsA(failure(kind)));

extension BindTest on KagariProgram {
  KagariFunc fn(String path, {KagariCall mode = KagariCall.sync}) =>
      own(bind(path, mode: mode));
  KagariRuntime actor() => own(createRuntime());
}
