using System.Collections.Concurrent;

namespace Kagari;

public readonly record struct EntryResult(Value Value, bool IsScriptError) : IDisposable
{
    public void Dispose() => Value.Dispose();
}

public sealed unsafe partial class Runtime : IDisposable
{
    private readonly Owner<KagariRuntime> owner;
    internal readonly ConcurrentQueue<KagariRoot> Orphans = new();
    internal readonly ConcurrentQueue<nint> Discarded = new();
    [ThreadStatic] internal static Runtime? Current;
    private bool active;
    private bool poisoned;
    internal Runtime(KagariRuntime* ptr) => owner = new(ptr, kagari_runtime_free);

    // Serialize actor turns (including async continuations), rejecting same-thread reentry.
    // SafeHandle stays referenced until the last native call in the turn returns.
    private readonly ref struct Turn
    {
        private readonly Runtime actor;
        private readonly Runtime? previous;
        private readonly Owner<KagariRuntime>.Borrow borrow;
        internal KagariRuntime* Ptr => borrow.Ptr;
        internal Turn(Runtime actor)
        {
            this.actor = actor;
            previous = Current;
            Monitor.Enter(actor.owner);
            try
            {
                if (actor.active) throw new KagariException(Status.InvalidState, "Actor already active");
                if (actor.poisoned) throw new KagariException(Status.Panic, "Actor poisoned");
                borrow = actor.owner.Acquire();
                actor.active = true;
                Current = actor;
            }
            catch { Monitor.Exit(actor.owner); throw; }
            try { actor.Drain(Ptr); }
            catch { Dispose(); throw; }
        }

        public void Dispose()
        {
            Current = previous;
            actor.active = false;
            borrow.Dispose();
            Monitor.Exit(actor.owner);
        }
    }

    private void Drain(KagariRuntime* rt)
    {
        while (Orphans.TryDequeue(out var root)) Check(kagari_root_drop(rt, root), null);
        while (Discarded.TryDequeue(out var task)) kagari_task_free(rt, (KagariTask*)task);
    }

    internal void TryDrain()
    {
        if (!Monitor.TryEnter(owner)) return;
        try
        {
            if (active || owner.IsClosed || poisoned) return;
            using var turn = new Turn(this);
        }
        finally { Monitor.Exit(owner); }
    }

    public void Dispose()
    {
        lock (owner)
        {
            if (active) throw new KagariException(Status.InvalidState, "Actor already active");
            if (owner.IsClosed) return;
            try { TryDrain(); }
            finally
            {
                owner.Dispose();
                wake?.TrySetResult(true);
            }
        }
    }

    internal void Poison() => poisoned = true;

    // The ABI cannot report an error from its void commit phase. A broken adapter
    // must not expose a successful result or allow further turns on this actor.
    public static void ReportCommitFailure() => Current?.Poison();
    internal bool Poisoned => poisoned;

    public void SetActorData(object? value)
    {
        using var turn = new Turn(this);
        KagariError* e;
        var data = Handles.Allocate(value);
        Handles.Transfer(data, kagari_runtime_set_actor_data(turn.Ptr, data, Handles.Release, &e), e);
    }

    internal Value Owned(KagariVal raw) => (Kind)raw.tag switch
    {
        Kind.Callback => new CallbackRoot(this, raw),
        Kind.Host or Kind.Root => new Root(this, raw),
        _ => new Value(raw)
    };

    internal static KagariVal Handle(KagariRoot root, Kind kind = Kind.Root) => new() { tag = (uint)kind, payload = new() { root = root } };

    internal Root Clone(Root root)
    {
        using var turn = new Turn(this);
        KagariRoot copy;
        KagariError* e;
        Check(kagari_root_clone(turn.Ptr, root.Require(this).payload.root, &copy, &e), e);
        return Owned(Handle(copy, (Kind)root.Raw.tag)).Root;
    }

    public Root NewString(string text)
    {
        using var turn = new Turn(this);
        using var args = new Inputs();
        KagariRoot root;
        KagariError* e;
        Check(kagari_string_new(turn.Ptr, args.Slice(text), &root, &e), e);
        return new(this, Handle(root));
    }

    internal string CopyString(Root root)
    {
        using var turn = new Turn(this);
        KagariError* e;
        KagariBytes* bytes;
        Check(kagari_string_copy(turn.Ptr, root.Require(this).payload.root, &bytes, &e), e);
        return Utf8.GetString(Copy(bytes));
    }

    internal Value GetField(Root root, string name)
    {
        using var turn = new Turn(this);
        using var args = new Inputs();
        KagariError* e;
        KagariVal value;
        Check(kagari_struct_get_field(turn.Ptr, root.Require(this).payload.root, args.Slice(name), &value, &e), e);
        return Owned(value);
    }

    public EntryResult RunEntry(CancellationToken token = default)
    {
        using var turn = new Turn(this);
        using var cancel = new Cancellation(token);
        KagariError* e;
        KagariVal value;
        byte failed;
        Check(kagari_runtime_run_entry(turn.Ptr, cancel.Ptr, &value, &failed, &e), e);
        return new(Owned(value), failed != 0);
    }

    private KagariVal[] Arguments(Value[]? values) => values?.Select(v => v.Argument(this)).ToArray() ?? [];

    public Value Call(Function function, Value[]? args = null, CancellationToken token = default)
    {
        using var turn = new Turn(this);
        using var f = function.Owner.Acquire();
        using var cancel = new Cancellation(token);
        var values = Arguments(args);
        KagariError* e;
        KagariVal value;
        fixed (KagariVal* p = values)
            Check(kagari_runtime_call(turn.Ptr, f.Ptr, p, (nuint)values.Length, cancel.Ptr, &value, &e), e);
        return Owned(value);
    }

    public Value CallCallback(CallbackRoot callback, Value[]? args = null, CancellationToken token = default)
    {
        using var turn = new Turn(this);
        using var cancel = new Cancellation(token);
        var values = Arguments(args);
        KagariError* e;
        KagariVal value;
        fixed (KagariVal* p = values)
            Check(kagari_runtime_call_callback(turn.Ptr, callback.Require(this).payload.root, p, (nuint)values.Length, cancel.Ptr, &value, &e), e);
        return Owned(value);
    }
}
