namespace Kagari;

public enum DriveStatus : uint { Idle = KAGARI_DRIVE_IDLE, Runnable = KAGARI_DRIVE_RUNNABLE, Waiting = KAGARI_DRIVE_WAITING }

public sealed class ScriptTask : IDisposable
{
    internal readonly Runtime Actor;
    private nint id;
    internal ScriptTask(Runtime actor, nint id) => (Actor, this.id) = (actor, id);
    internal nint Require()
    {
        var ptr = Volatile.Read(ref id);
        if (ptr == IntPtr.Zero) throw new ObjectDisposedException(nameof(ScriptTask));
        return ptr;
    }
    public bool Poll() => Actor.Poll(this);
    public void Cancel() => Actor.Cancel(this);
    public Value TakeResult() => Actor.Take(this);
    ~ScriptTask() => Actor.Discarded.Enqueue(id);
    public void Dispose()
    {
        var ptr = Interlocked.Exchange(ref id, IntPtr.Zero);
        if (ptr == IntPtr.Zero) return;
        GC.SuppressFinalize(this);
        Actor.Discarded.Enqueue(ptr);
        Actor.TryDrain();
    }
}

public sealed partial class Runtime
{
    private TaskCompletionSource<bool>? wake;
    public unsafe ScriptTask Submit(Function function, Value[]? args = null, CancellationToken admission = default)
    {
        using var turn = new Turn(this);
        using var f = function.Owner.Acquire();
        using var cancel = new Cancellation(admission);
        var values = Arguments(args);
        KagariError* e;
        KagariTask* task;
        fixed (KagariVal* p = values)
            Check(kagari_runtime_submit(turn.Ptr, f.Ptr, p, (nuint)values.Length, cancel.Ptr, &task, &e), e);
        return new(this, (nint)task);
    }

    public unsafe DriveStatus DriveReady()
    {
        using var turn = new Turn(this);
        uint state;
        KagariError* e;
        Check(kagari_runtime_drive_ready(turn.Ptr, &state, &e), e);
        return (DriveStatus)state;
    }

    internal unsafe void Cancel(ScriptTask task)
    {
        using var turn = new Turn(this);
        KagariError* e;
        Check(kagari_task_cancel(turn.Ptr, (KagariTask*)task.Require(), &e), e);
    }

    internal unsafe bool Poll(ScriptTask task)
    {
        using var turn = new Turn(this);
        KagariError* e;
        byte ready;
        Check(kagari_task_poll(turn.Ptr, (KagariTask*)task.Require(), &ready, &e), e);
        return ready != 0;
    }

    internal unsafe Value Take(ScriptTask task)
    {
        using var turn = new Turn(this);
        KagariError* e;
        KagariVal result;
        Check(kagari_task_take_result(turn.Ptr, (KagariTask*)task.Require(), &result, &e), e);
        return Owned(result);
    }

#if UNITY_5_3_OR_NEWER
    private static readonly unsafe Handles.DropDelegate KeepWake = Wake;
    [AOT.MonoPInvokeCallback(typeof(Handles.DropDelegate))]
#else
    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
#endif
    private static unsafe void Wake(void* data)
    {
        try { Handles.Get<TaskCompletionSource<bool>>(data).TrySetResult(true); }
        catch { /* Notifications cannot unwind into the worker. */ }
    }

    // A driver that has no task queue may drop the waker without calling it.
    // Retire that edge too, so a later submission cannot inherit a dead signal.
#if UNITY_5_3_OR_NEWER
    private static readonly unsafe Handles.DropDelegate KeepDropWake = DropWake;
    [AOT.MonoPInvokeCallback(typeof(Handles.DropDelegate))]
#else
    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
#endif
    private static unsafe void DropWake(void* data)
    {
        try
        {
            var signal = Handles.Get<TaskCompletionSource<bool>>(data);
            Handles.Free(data);
            signal.TrySetResult(false);
        }
        catch { /* Native destructor. */ }
    }

    // All observers share one edge. Arm before checking readiness, never drive in Wake.
    public unsafe Task ArmWaker()
    {
        using var turn = new Turn(this);
        if (wake is { Task.IsCompleted: false }) return wake.Task;
        var signal = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
#if UNITY_5_3_OR_NEWER
        var notify = (delegate* unmanaged[Cdecl]<void*, void>)Marshal.GetFunctionPointerForDelegate(KeepWake);
        var release = (delegate* unmanaged[Cdecl]<void*, void>)Marshal.GetFunctionPointerForDelegate(KeepDropWake);
#else
        delegate* unmanaged[Cdecl]<void*, void> notify = &Wake;
        delegate* unmanaged[Cdecl]<void*, void> release = &DropWake;
#endif
        var data = Handles.Allocate(signal);
        KagariError* e;
        Handles.Transfer(data, kagari_runtime_set_waker(turn.Ptr, notify, data, release, &e), e);
        wake = signal;
        return signal.Task;
    }

    public async Task<Value> CallAsync(Function function, Value[]? args = null, CancellationToken token = default)
    {
        try
        {
            using var task = Submit(function, args, token);
            var waitToken = token;
            while (true)
            {
                if (waitToken.IsCancellationRequested)
                {
                    task.Cancel();
                    waitToken = default;
                }
                var signal = ArmWaker();
                var state = DriveReady();
                if (task.Poll()) return task.TakeResult();
                if (state == DriveStatus.Runnable) continue;
                if (!waitToken.CanBeCanceled) await signal.ConfigureAwait(false);
                else
                {
                    var cancelled = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                    using var registration = waitToken.Register(() => cancelled.TrySetResult(true));
                    await Task.WhenAny(signal, cancelled.Task).ConfigureAwait(false);
                }
            }
        }
        catch (KagariException error) when (error.Status == Status.Cancelled)
        {
            throw new OperationCanceledException(error.Message, error, token);
        }
    }

    public async Task<T> CallAsync<T>(Function function, Value[]? args = null, CancellationToken token = default)
    {
        var result = await CallAsync(function, args, token).ConfigureAwait(false);
        try
        {
            var value = result.As<T>();
            if (value is Root) result = default;
            return value;
        }
        finally { result.Dispose(); }
    }
}
