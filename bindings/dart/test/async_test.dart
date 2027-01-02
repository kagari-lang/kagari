import 'dart:async';

import 'package:kagari/kagari.dart';
import 'package:test/test.dart';

import 'support.dart';

typedef Setup = ({
  KagariRuntime actor,
  KagariProgram program,
  KagariFunc fetch,
  KagariFunc reply,
});
Setup setup({
  KagariPendingProvider? request,
  KagariPendingProvider? translate,
  void Function(List<Object?>, KagariCompleter)? manual,
  String? script,
}) {
  final engine = own(
    KagariEngine.build(
      (b) => b.module('game', (m) {
        if (manual == null) {
          m.pendingFn(
            'request',
            integer,
            request ?? (args, _) async => args.single,
          );
        } else {
          m.pendingWithCompleter('request', integer, manual);
        }
        m.pendingFn(
          'translate',
          text,
          translate ?? (args, _) async => args.single,
        );
      }),
    ),
  );
  final p = own(
    script == null
        ? engine.loadBytes(extra('async'))
        : engine.compileSource(script),
  );
  engine.dispose();
  return (
    actor: p.actor(),
    program: p,
    fetch: own(p.bindAsync('fetch', signature: integer)),
    reply: own(p.bindAsync('reply', signature: text)),
  );
}

KagariDrive drive(KagariRuntime actor) {
  var state = actor.driveReady();
  while (state == KagariDrive.runnable) {
    state = actor.driveReady();
  }
  return state;
}

void main() {
  test('cold submission, one-shot replacement, partial readiness and immediate rearm', () async {
    final jobs = <int, KagariCompleter>{};
    final s = setup(
      manual: (args, done) {
        jobs[args.single as int] = own(done.retain());
      },
    );
    final a = s.actor;
    expect(drive(a), KagariDrive.idle);
    rejected(
      E.cancelled,
      () => a.submit(s.fetch, args: [9], cancel: stopped()),
    );
    final admission = own(KagariCancel());
    final first = own(a.submit(s.fetch, args: [1], cancel: admission));
    admission.trigger();
    final second = own(a.submit(s.fetch, args: [2]));
    expect(jobs, isEmpty);
    expect(drive(a), KagariDrive.waiting);
    expect(jobs.length, 2);
    rejected(E.invalidState, first.takeResult);
    expect(first.poll(), isFalse);
    final wake = Completer<void>();
    var count = 0;
    a.setWaker(() {
      count += 100;
    });
    a.setWaker(() {
      count++;
      wake.complete();
      throw 'wake isolated';
    });
    final worker = jobs[2]!;
    rejected(E.invalidArgument, () => worker.resolveVal('wrong'));
    expect(worker.resolveVal(41), KagariOutcome.accepted);
    await wake.future;
    expect(worker.cancel(), KagariOutcome.alreadyCompleted);
    expect(second.poll(), isFalse);
    expect(drive(a), KagariDrive.waiting);
    expect(second.poll(), isTrue);
    expect(second.takeResult<int>(), 42);
    rejected(E.invalidState, second.poll);
    rejected(E.invalidState, second.takeResult);
    expect(first.poll(), isFalse);
    expect(jobs[1]!.resolveVal(40), KagariOutcome.accepted);
    final again = Completer<void>();
    a.setWaker(again.complete);
    await again.future;
    expect(count, 1);
    expect(drive(a), KagariDrive.idle);
    expect(first.takeResult<int>(), 41);
  });
  test('manual cancellation, abandonment, late reply and retired endpoint', () {
    late KagariCompleter worker;
    final s = setup(
      manual: (args, done) {
        worker = own(done.retain());
      },
    );
    final a = s.actor;
    final cold = own(a.submit(s.fetch, args: [0]));
    cold.cancel();
    expect(drive(a), KagariDrive.idle);
    rejected(E.cancelled, cold.takeResult);
    for (var i = 0; i < 6; i++) {
      final task = own(a.submit(s.fetch, args: [i]));
      expect(drive(a), KagariDrive.waiting);
      expect(worker.isCancelled, isFalse);
      switch (i) {
        case 0:
          worker.dispose();
        case 1:
          expect(worker.cancel(), KagariOutcome.accepted);
        case 2:
          expect(worker.resolveVal(1), KagariOutcome.accepted);
          task.cancel();
        case 3:
          task.cancel();
        case 4:
          task.dispose();
          expect(worker.resolveVal(1), KagariOutcome.accepted);
        case 5:
          expect(worker.reject('refused'), KagariOutcome.accepted);
      }
      expect(drive(a), KagariDrive.idle);
      if (i != 4)
        rejected(i == 5 ? E.hostCallback : E.cancelled, task.takeResult);
      rejected(E.invalidState, task.poll);
      if (i == 3) {
        expect(worker.isCancelled, isTrue);
        expect(worker.resolveVal(1), KagariOutcome.retired);
      }
    }
  });
  test('Future snapshots outlive arguments, program and function; errors cross both async phases', () async {
    final s = setup(
      request: (args, cancel) {
        switch (args.single) {
          case -1:
            throw 'startup failure';
          case -2:
            return Future.error(StateError('async failure'));
          case -3:
            return Future.value('wrong');
          case -4:
            return Future.value(1 << 40);
          default:
            return Future.value(args.single);
        }
      },
      translate: (args, cancel) async {
        await Future<void>.delayed(Duration.zero);
        if (args.single == 'bad') return '\udfff';
        return '${args.single}!';
      },
    );
    final a = s.actor;
    s.program.dispose();
    for (final id in [-1, -2, -3, -4]) {
      await expectLater(
        a.callAsync<int>(s.fetch, args: [id]),
        throwsA(failure(E.hostCallback)),
      );
    }
    await expectLater(
      a.callAsync<String>(s.reply, args: ['bad']),
      throwsA(failure(E.hostCallback)),
    );
    await expectLater(
      a.callAsync<int>(s.fetch, args: [1], cancel: stopped()),
      throwsA(failure(E.cancelled)),
    );
    final input = own(a.newString('a\x00猫'));
    final response = a.callAsync<String>(s.reply, args: [input]);
    input.dispose();
    s.reply.dispose();
    expect(await response, 'a\x00猫!');
    expect(await a.callAsync<int>(s.fetch, args: [41]), 42);
  });
  test(
    'one driver multiplexes Futures without busy waiting or stealing the waker',
    () async {
      final allStarted = Completer<void>();
      final jobs = <int, Completer<int>>{};
      final s = setup(
        request: (args, cancel) {
          final work = jobs[args.single as int] = Completer<int>();
          if (jobs.length == 3) allStarted.complete();
          return work.future;
        },
      );
      final a = s.actor;
      final calls = [
        for (var i = 0; i < 3; i++) a.callAsync<int>(s.fetch, args: [i]),
      ];
      await allStarted.future;
      rejected(E.invalidState, () => a.setWaker(() {}));
      for (final i in [2, 0, 1]) {
        jobs[i]!.complete(i);
        expect(await calls[i], i + 1);
      }
      expect(drive(a), KagariDrive.idle);
    },
  );
  test(
    'trigger through clone and timeout both cancel parked tasks then redrive',
    () async {
      for (final timed in [false, true]) {
        final pending = Completer<int>(), started = Completer<void>();
        late KagariProducerCancel producer;
        final s = setup(
          request: (args, cancel) {
            if (args.first != 0) return 41;
            producer = cancel;
            started.complete();
            return pending.future;
          },
        );
        final token = own(KagariCancel()), copy = own(token.clone());
        final value = s.actor.callAsync<int>(
          s.fetch,
          args: [0],
          cancel: token,
          timeout: timed ? const Duration(milliseconds: 100) : null,
        );
        final failureObserved = expectLater(
          value,
          throwsA(failure(E.cancelled)),
        );
        await started.future;
        if (!timed) copy.trigger();
        await failureObserved;
        expect(producer.isCancelled, isTrue);
        expect(drive(s.actor), KagariDrive.idle);
        pending.complete(42);
        expect(await s.actor.callAsync<int>(s.fetch, args: [1]), 42);
      }
    },
  );
  test('shutdown with parked Future and late completion or error', () async {
    for (final fails in [false, true]) {
      final started = Completer<void>(), pending = Completer<int>();
      late KagariProducerCancel producer;
      final s = setup(
        request: (args, cancel) {
          producer = cancel;
          started.complete();
          return pending.future;
        },
      );
      final future = s.actor.callAsync<int>(s.fetch, args: [1]);
      final checked = expectLater(future, throwsA(failure(E.invalidState)));
      await started.future;
      s.program.dispose();
      s.actor.dispose();
      s.actor.dispose();
      await checked;
      expect(producer.isCancelled, isTrue);
      if (fails) {
        pending.completeError('late');
      } else {
        pending.complete(42);
      }
      await Future<void>.delayed(Duration.zero);
      rejected(E.invalidState, s.actor.driveReady);
    }
  });
  test('manual endpoint outlives shutdown; in-flight wakes cannot reenter a disposed actor', () async {
    late KagariCompleter endpoint;
    final s = setup(
      manual: (args, worker) {
        endpoint = own(worker.retain());
      },
    );
    for (var i = 0; i < 24; i++) {
      final a = s.program.actor();
      final task = own(a.submit(s.fetch, args: [i]));
      expect(drive(a), KagariDrive.waiting);
      a.setWaker(() {
        if (!a.isDisposed) a.driveReady();
      });
      if (i.isEven) expect(endpoint.resolveVal(5), KagariOutcome.accepted);
      a.dispose();
      rejected(E.invalidState, task.poll);
      if (i.isOdd) expect(endpoint.resolveVal(5), KagariOutcome.retired);
      endpoint.dispose();
    }
    await Future<void>.delayed(Duration.zero);
  });
  if (full)
    test('admitted async body stays selected, ordinary inner calls adopt reload', () {
      final src =
          '${source('async').replaceFirst('.await + 1', '.await + 10 + current()')}\nfn current() -> i32 { 1 }\n';
      final s = setup(script: src, manual: (_, done) => done.resolveVal(0));
      final old = own(s.actor.submit(s.fetch, args: [0]));
      s.program.reloadSource(
        src.replaceFirst('+ 10', '+ 30').replaceFirst('{ 1 }', '{ 2 }'),
      );
      final fresh = own(s.actor.submit(s.fetch, args: [1]));
      expect(drive(s.actor), KagariDrive.idle);
      expect(old.takeResult<int>(), 12);
      expect(fresh.takeResult<int>(), 32);
    });
}
