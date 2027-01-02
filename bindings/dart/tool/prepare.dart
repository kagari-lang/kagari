// Test setup only. Use the checkout's compiler and platform core for every
// fixture; the Dart package and the minimal DLL never need a compiler.
import 'dart:convert';
import 'dart:io';

String run(String command, List<String> args) {
  final result = Process.runSync(command, args, workingDirectory: '../..');
  stderr.write(result.stderr);
  if (result.exitCode != 0) {
    stdout.write(result.stdout);
    throw ProcessException(
      command,
      args,
      'Fixture setup failed',
      result.exitCode,
    );
  }
  return result.stdout as String;
}

void main() {
  stdout.write(
    run('cargo', [
      'test',
      '--locked',
      '-p',
      'kagari',
      '--test',
      'capi_artifacts',
      '--',
      '--ignored',
      '--exact',
      'produce',
    ]),
  );
  // Use Cargo's actual dependency directories, not an assumed target layout.
  final build = run('cargo', [
    'build',
    '--locked',
    '-p',
    'kagari',
    '--no-default-features',
    '--features',
    'source',
    '--message-format=json-render-diagnostics',
  ]);
  final dirs = <String>{};
  String? sdk;
  for (final line in const LineSplitter().convert(build)) {
    final record = jsonDecode(line);
    if (record['reason'] != 'compiler-artifact') continue;
    for (final path in (record['filenames'] as List).cast<String>()) {
      dirs.add(File(path).parent.path);
      if (path.endsWith('.rlib') && record['target']['name'] == 'kagari') {
        sdk = path;
      }
    }
  }
  if (sdk == null) throw StateError('No SDK rlib from cargo build');
  const out = 'target/ffi09';
  Directory('../../$out').createSync(recursive: true);
  final exe = '$out/produce${Platform.isWindows ? '.exe' : ''}';
  File('../../$out/deps.rsp')
      .writeAsStringSync(dirs.map((dir) => '-Ldependency=$dir\n').join());
  run('rustc', [
    '--edition',
    '2024',
    '-D',
    'warnings',
    '--extern',
    'kagari=$sdk',
    '@$out/deps.rsp',
    'bindings/dart/tool/fixtures.rs',
    '-o',
    exe,
  ]);
  run(File('../../$exe').absolute.path, []);
}
