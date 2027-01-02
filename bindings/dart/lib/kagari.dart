/// Isolate-local Kagari C ABI. Dispose owned resources deterministically.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'src/abi.dart' as c;
import 'src/wake.dart';

part 'src/native.dart';
part 'src/engine.dart';
part 'src/values.dart';
part 'src/runtime.dart';
part 'src/providers.dart';
part 'src/async.dart';
part 'src/slice.dart';
