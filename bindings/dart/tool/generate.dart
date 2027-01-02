import 'dart:io';

final header = File('../../crates/kagari-capi/include/kagari.h');
final output = File('lib/src/abi.dart');

void main() =>
    output.writeAsStringSync(Header().generate(header.readAsStringSync()));

String camel(String name) =>
    name.replaceAllMapped(RegExp(r'_(\w)'), (m) => m[1]!.toUpperCase());

/// Parser for cbindgen's C11 subset. Consume every declaration; a new form
/// must be understood before it can become part of the generated transport.
class Header {
  final types = <String, String>{
    'uint8_t': 'Uint8',
    'uint32_t': 'Uint32',
    'uint64_t': 'Uint64',
    'int64_t': 'Int64',
    'size_t': 'Size',
    'void': 'Void',
    'float': 'Float',
    'double': 'Double',
    'bool': 'Bool',
  };
  final constants = <String>{},
      layouts = <String>{},
      callbacks = <String>{},
      exports = <String>{};
  final out = StringBuffer(
    '''// Generated from kagari.h by tool/generate.dart. Do not edit.
// dart format off
import 'dart:ffi';

''',
  );
  final bindings = StringBuffer();

  String native(String raw) {
    final t = raw.replaceAll(RegExp(r'\b(const|union|struct)\b|\s'), '');
    if (t.endsWith('*'))
      return 'Pointer<${native(t.substring(0, t.length - 1))}>';
    return types[t] ?? (throw FormatException('Unknown C type: $raw'));
  }

  String dart(String t) => switch (t) {
    'Void' => 'void',
    'Bool' => 'bool',
    'Float' || 'Double' => 'double',
    'Uint8' || 'Uint32' || 'Uint64' || 'Int64' || 'Size' => 'int',
    _ => t,
  };

  (String, String) named(String decl) {
    final m = RegExp(r'^(.+[ *])(\w+)$').firstMatch(decl.trim())!;
    return (native(m[1]!), m[2]!);
  }

  String generate(String source) {
    final clean = source
        .replaceAll(RegExp(r'/\*.*?\*/', dotAll: true), '')
        .replaceAll(RegExp(r'//[^\n]*'), '');
    final decls = StringBuffer();
    for (final line in clean.split('\n').map((s) => s.trim())) {
      if (line.startsWith('#define KAGARI_') && line != '#define KAGARI_H') {
        final m = RegExp(r'^#define KAGARI_(\w+) (.+)$').firstMatch(line)!;
        constants.add(m[1]!);
        out.writeln('const ${m[1]} = ${m[2]!.replaceAll('KAGARI_', '')};');
      } else if (!line.startsWith('#') &&
          line != 'extern "C" {' &&
          line != '}') {
        decls.write(' $line');
      }
    }
    var rest = decls.toString().replaceAll(RegExp(r'\s+'), ' ').trim();
    while (rest.isNotEmpty) {
      final m = RegExp(r'^(?:[^;{}]|\{[^{}]*\})+;').firstMatch(rest);
      if (m == null) throw FormatException(rest);
      declaration(rest.substring(0, m.end - 1));
      rest = rest.substring(m.end).trimLeft();
    }
    out.writeln(
      'final class Api {\n  final DynamicLibrary library;\n  Api(this.library);',
    );
    out.write(bindings);
    out.writeln('  void verifySymbols() {');
    for (final name in exports) {
      out.writeln('    ${camel(name)};');
    }
    out.writeln('  }\n}');
    return out.toString();
  }

  void declaration(String s) {
    var m = RegExp(r'^typedef struct (\w+) \1$').firstMatch(s);
    if (m != null) {
      final n = m[1]!;
      types[n] = n;
      out.writeln('final class $n extends Opaque {}');
      return;
    }
    m = RegExp(r'^typedef (\w+) (\w+)$').firstMatch(s);
    if (m != null) {
      types[m[2]!] = native(m[1]!);
      return;
    }
    m = RegExp(r'^typedef (struct|union) (\w+) \{ (.*) \} \2$').firstMatch(s);
    if (m != null) {
      final n = m[2]!;
      layouts.add(n);
      types[n] = n;
      out.writeln(
        '\nfinal class $n extends ${m[1] == 'union' ? 'Union' : 'Struct'} {',
      );
      for (final field in m[3]!.split(';').where((e) => e.isNotEmpty)) {
        final (t, key) = named(field);
        if (t != dart(t)) out.writeln('  @$t()');
        out.writeln(
          '  external ${dart(t)} ${key == 'as' ? 'payload' : camel(key)};',
        );
      }
      out.writeln('}\n');
      return;
    }
    m = RegExp(r'^typedef (\w+) \(\*(\w+)\)\((.*)\)$').firstMatch(s);
    if (m != null) {
      final n = m[2]!;
      callbacks.add(n);
      types[n] = 'Pointer<NativeFunction<$n>>';
      out.writeln(
        'typedef $n = ${native(m[1]!)} Function(${m[3]!.split(',').map(native).join(', ')});',
      );
      return;
    }
    m = RegExp(r'^(.+[ *])kagari_(\w+)\((.*)\)$').firstMatch(s);
    if (m == null) throw FormatException(s);
    final ret = native(m[1]!),
        name = m[2]!,
        args = m[3] == 'void'
            ? <String>[]
            : m[3]!.split(',').map((arg) => named(arg).$1);
    exports.add(name);
    final c = '$ret Function(${args.join(', ')})';
    final d = '${dart(ret)} Function(${args.map(dart).join(', ')})';
    bindings.writeln(
      "  late final ${camel(name)} = library.lookupFunction<$c, $d>('kagari_$name');",
    );
  }
}
