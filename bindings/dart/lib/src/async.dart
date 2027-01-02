part of '../kagari.dart';

final class KagariCancel extends _Handle<c.KagariCancel> {
  final Set<void Function()> _listeners;
  factory KagariCancel({KagariLibrary? library}) {
    final lib = library ?? KagariLibrary.instance;
    return KagariCancel._(lib, lib._api.cancelNew(), {});
  }
  KagariCancel._(
    KagariLibrary lib,
    Pointer<c.KagariCancel> ptr,
    this._listeners,
  ) : super(lib, ptr, 'cancel_free');
  KagariCancel clone() {
    _live();
    return KagariCancel._(_lib, _api.cancelClone(_ptr), _listeners);
  }

  bool get isCancelled {
    _live();
    return _api.cancelIsCancelled(_ptr);
  }

  void trigger() {
    _live();
    _api.cancelTrigger(_ptr);
    for (final notify in _listeners.toList()) {
      notify();
    }
  }
}

enum KagariOutcome { accepted, alreadyCompleted, retired }

/// Retained, detached producer endpoint. Never refers to actor memory.
final class KagariCompleter extends _Handle<c.KagariCompleter> {
  final KagariCancel _cancel;
  final KagariType _type;
  KagariCompleter._(
    KagariLibrary lib,
    Pointer<c.KagariCompleter> ptr,
    this._cancel,
    this._type,
  ) : super(lib, ptr, 'completer_release');
  factory KagariCompleter._retain(
    KagariLibrary lib,
    Pointer<c.KagariCompleter> ptr,
    Pointer<c.KagariCancel> token,
    KagariType type,
  ) {
    final cancel = KagariCancel._(lib, lib._api.cancelClone(token), {});
    try {
      return KagariCompleter._(
        lib,
        lib._api.completerRetain(ptr),
        cancel,
        type,
      );
    } catch (_) {
      cancel.dispose();
      rethrow;
    }
  }
  KagariCompleter retain() {
    _live();
    return KagariCompleter._retain(_lib, _ptr, _cancel._ptr, _type);
  }

  bool get isCancelled => _cancel.isCancelled;
  @override
  void dispose() {
    super.dispose();
    _cancel.dispose();
  }

  KagariOutcome _finish(int Function(_Frame, Pointer<Uint32>) invoke) =>
      _lib._frame((f) {
        f.pin(this);
        final out = f.alloc<Uint32>(sizeOf<Uint32>());
        f.check(invoke(f, out));
        return switch (out.value) {
          c.COMPLETE_ACCEPTED => KagariOutcome.accepted,
          c.COMPLETE_ALREADY_COMPLETED => KagariOutcome.alreadyCompleted,
          c.COMPLETE_RETIRED => KagariOutcome.retired,
          _ => _state('Invalid completion outcome'),
        };
      });
  KagariOutcome cancel() =>
      _finish((f, out) => _api.completerCancel(_ptr, out, f.error));
  KagariOutcome reject(String message) => _finish(
    (f, out) => _api.completerReject(_ptr, f.text(message), out, f.error),
  );
  KagariOutcome resolveBytes(String text) => _finish(
    (f, out) => _api.completerResolveBytes(_ptr, f.text(text), out, f.error),
  );
  KagariOutcome resolveVal(Object? value) => _finish((f, out) {
    _writeScalar(f.value.ref, _type, value);
    return _api.completerResolveVal(_ptr, f.value.ref, out, f.error);
  });
}

/// Read-only producer cancellation. A suspended handler may still inspect
/// the final cancellation state after the actor releases the endpoint.
final class KagariProducerCancel {
  KagariCancel? _token;
  bool _cancelled = false;
  KagariProducerCancel._(this._token);
  bool get isCancelled => _token?.isCancelled ?? _cancelled;
  void _detach() {
    _cancelled = isCancelled;
    _token = null;
  }
}

final class _Pending {
  KagariRuntime? actor;
  final KagariCompleter worker;
  final KagariProducerCancel cancel;
  _Pending(this.actor, this.worker)
    : cancel = KagariProducerCancel._(worker._cancel) {
    actor!._pending.add(this);
  }
  Future<void> run(KagariPendingProvider invoke, List<Object?> args) async {
    try {
      final reply = await invoke(args, cancel);
      if (worker.isDisposed) return;
      if (worker._type == KagariType.string && reply is String) {
        worker.resolveBytes(reply);
      } else {
        worker.resolveVal(reply);
      }
    } catch (e) {
      if (!worker.isDisposed) {
        try {
          worker.reject(_message(e));
        } catch (_) {
          /* Last release also retires unanswered work. */
        }
      }
    } finally {
      close();
    }
  }

  void close() {
    if (actor == null) return;
    actor!._pending.remove(this);
    actor = null;
    cancel._detach();
    worker.dispose();
  }
}

enum KagariDrive { idle, runnable, waiting }

final class KagariTask implements KagariResource {
  final KagariRuntime _actor;
  final Pointer<c.KagariTask> _ptr;
  bool _closed = false;
  KagariTask._(this._actor, this._ptr);
  @override
  bool get isDisposed => _closed || _actor.isDisposed;
  void _live() {
    if (isDisposed) _state('Task closed');
  }

  bool poll() => _actor._enter((f) {
    _live();
    final ready = f.alloc<Bool>(sizeOf<Bool>());
    f.check(f.api.taskPoll(_actor._ptr, _ptr, ready, f.error));
    return ready.value;
  });
  void cancel() => _actor._enter((f) {
    _live();
    f.check(f.api.taskCancel(_actor._ptr, _ptr, f.error));
  });
  T takeResult<T>() {
    if (!poll()) _state('Task pending');
    return _take<T>();
  }

  T _take<T>() => _actor._enter((f) {
    _live();
    final status = f.api.taskTakeResult(_actor._ptr, _ptr, f.value, f.error);
    _closed = true; // All terminal outcomes consume the observation.
    f.check(status);
    return f.result<T>(f.value.ref);
  });
  @override
  void dispose() {
    if (isDisposed) return;
    if (_actor._poison == null)
      _actor._enter((f) => f.api.taskFree(_actor._ptr, _ptr));
    _closed = true;
  }
}

extension KagariAsync on KagariRuntime {
  /// Here cancel covers admission only. Use task.cancel() after submission.
  KagariTask submit(
    KagariFunc fn, {
    List<Object?> args = const [],
    KagariCancel? cancel,
  }) => _enter((f) {
    final func = f.pin(fn),
        token = f.token(cancel),
        out = f.out<c.KagariTask>();
    final params = fn.signature.params, values = f.arguments(args, params);
    f.check(
      _api.runtimeSubmit(
        _ptr,
        func,
        values,
        params.length,
        token,
        out,
        f.error,
      ),
    );
    return KagariTask._(this, out.value);
  });
  KagariDrive driveReady() {
    final state = _drive();
    _driver.schedule();
    return state;
  }

  KagariDrive _drive() => _enter((f) {
    final status = f.alloc<Uint32>(sizeOf<Uint32>());
    f.check(_api.runtimeDriveReady(_ptr, status, f.error));
    for (final worker in _pending.toList()) {
      if (worker.cancel.isCancelled) worker.close();
    }
    return switch (status.value) {
      c.DRIVE_IDLE => KagariDrive.idle,
      c.DRIVE_RUNNABLE => KagariDrive.runnable,
      c.DRIVE_WAITING => KagariDrive.waiting,
      _ => _state('Unknown drive state'),
    };
  });
  void setWaker(void Function() notify) {
    if (_driver.active) _state('Future driver owns the waker');
    _arm(notify);
  }

  void _arm(void Function() notify) => _enter((f) {
    final registration = WakeRegistration(notify);
    registration.install(
      (wake, drop) => f.check(
        _api.runtimeSetWaker(
          _ptr,
          wake,
          _userdata(registration),
          drop,
          f.error,
        ),
      ),
    );
  });

  /// Cancellation and timeout request task cancellation and drive to retirement.
  Future<T> callAsync<T>(
    KagariFunc fn, {
    List<Object?> args = const [],
    KagariCancel? cancel,
    Duration? timeout,
  }) async {
    final task = submit(fn, args: args, cancel: cancel);
    return _driver.observe<T>(task, cancel, timeout);
  }
}

final class _Observation<T> {
  final KagariTask task;
  final Completer<T> result = Completer<T>();
  bool cancelled = false;
  _Observation(this.task);
  void deliver() {
    try {
      result.complete(task._take<T>());
    } catch (e, s) {
      result.completeError(e, s);
    }
  }
}

final class _Driver {
  final KagariRuntime actor;
  final _waiting = <_Observation<dynamic>>{};
  bool _scheduled = false;
  bool get active => _waiting.isNotEmpty;
  _Driver(this.actor);

  Future<T> observe<T>(
    KagariTask task,
    KagariCancel? token,
    Duration? timeout,
  ) {
    final obs = _Observation<T>(task);
    _waiting.add(obs);
    void cancel() {
      obs.cancelled = true;
      schedule();
    }

    token?._listeners.add(cancel);
    if (token?.isCancelled == true) cancel();
    final timer = timeout == null ? null : Timer(timeout, cancel);
    schedule();
    return obs.result.future.whenComplete(() {
      timer?.cancel();
      token?._listeners.remove(cancel);
    });
  }

  void schedule() {
    if (_scheduled || !active) return;
    _scheduled = true;
    Timer.run(_pump);
  }

  void _pump() {
    _scheduled = false;
    if (!active) return;
    try {
      for (final obs in _waiting) {
        if (obs.cancelled) {
          obs.task.cancel();
          obs.cancelled = false;
        }
      }
      final state = actor._drive();
      for (final obs in _waiting.toList()) {
        if (obs.task.poll()) {
          _waiting.remove(obs);
          obs.deliver();
        }
      }
      if (!active) return;
      switch (state) {
        case KagariDrive.runnable:
          schedule();
        case KagariDrive.waiting:
          actor._arm(schedule);
        case KagariDrive.idle:
          _state('Idle actor has unfinished tasks');
      }
    } catch (e, s) {
      stop(e, s);
    }
  }

  void stop([Object? error, StackTrace? stack]) {
    for (final obs in _waiting) {
      obs.task.dispose();
      obs.result.completeError(
        error ??
            const KagariException(
              KagariErrorKind.invalidState,
              'Actor disposed',
            ),
        stack,
      );
    }
    _waiting.clear();
  }
}
