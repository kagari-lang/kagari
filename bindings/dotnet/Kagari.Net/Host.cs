namespace Kagari;

public readonly unsafe struct HostField(string name, Kind kind, void* get, void* prepare = null, void* commit = null)
{
    internal readonly string Name = name;
    internal readonly Kind Kind = kind;
    internal readonly void* Get = get;
    internal readonly void* Prepare = prepare;
    internal readonly void* Commit = commit;
}

public sealed unsafe class HostType : IDisposable
{
    internal readonly Owner<KagariHostTypeId> Owner;
    internal HostType(KagariHostTypeId* id) => Owner = new(id, kagari_host_type_id_free);
    public void Dispose() => Owner.Dispose();
}

// Disposing the token alone does not revoke existing proxies.
public sealed unsafe class RegisteredHost : IDisposable
{
    internal readonly Owner<KagariRegisteredHost> Owner;
    internal RegisteredHost(KagariRegisteredHost* ptr) => Owner = new(ptr, kagari_registered_host_free);
    public void Dispose() => Owner.Dispose();
}

public sealed unsafe partial class Runtime
{
    // The C contract excludes aliasing between any two active loans/registrations.
    private static readonly ConditionalWeakTable<object, object> Payloads = new();
    private static void* Lend(object payload)
    {
        if (payload == null) throw new ArgumentNullException(nameof(payload));
        lock (Payloads)
        {
            if (Payloads.TryGetValue(payload, out _)) throw new InvalidOperationException("Host payload is already lent");
            Payloads.Add(payload, payload);
            try { return Handles.Allocate(payload); }
            catch { Payloads.Remove(payload); throw; }
        }
    }

    private static void Return(void* ptr)
    {
        lock (Payloads) Payloads.Remove(Handles.Get<object>(ptr));
        Handles.Free(ptr);
    }

#if UNITY_5_3_OR_NEWER
    private static readonly Handles.DropDelegate KeepReturn = ReleasePayload;
    [AOT.MonoPInvokeCallback(typeof(Handles.DropDelegate))]
#else
    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
#endif
    private static void ReleasePayload(void* ptr)
    {
        try { Return(ptr); } catch { /* Native destructor. */ }
    }

    public RegisteredHost RegisterHost(HostType type, object payload)
    {
        using var turn = new Turn(this);
        using var id = type.Owner.Acquire();
#if UNITY_5_3_OR_NEWER
        var drop = (delegate* unmanaged[Cdecl]<void*, void>)Marshal.GetFunctionPointerForDelegate(KeepReturn);
#else
        delegate* unmanaged[Cdecl]<void*, void> drop = &ReleasePayload;
#endif
        var data = Lend(payload);
        KagariRegisteredHost* reg;
        KagariError* e;
        var status = kagari_runtime_register_host(turn.Ptr, id.Ptr, data, drop, &reg, &e);
        if (status != 0) Return(data);
        Check(status, e);
        return new(reg);
    }

    public Root RootHost(RegisteredHost registration)
    {
        using var turn = new Turn(this);
        using var reg = registration.Owner.Acquire();
        KagariRoot root;
        KagariError* e;
        Check(kagari_runtime_root_host(turn.Ptr, reg.Ptr, &root, &e), e);
        return new(this, Handle(root, Kind.Host));
    }

    public void RemoveHost(RegisteredHost registration)
    {
        using var turn = new Turn(this);
        using var reg = registration.Owner.Acquire();
        KagariError* e;
        Check(kagari_runtime_remove_host(turn.Ptr, reg.Ptr, &e), e);
    }

    public Value CallScoped(Function function, HostType type, object payload, Value[]? args = null, CancellationToken token = default)
    {
        using var turn = new Turn(this);
        using var f = function.Owner.Acquire();
        using var id = type.Owner.Acquire();
        using var cancel = new Cancellation(token);
        var values = Arguments(args);
        var data = Lend(payload);
        try
        {
            KagariError* e;
            KagariVal value;
            fixed (KagariVal* p = values)
                Check(kagari_runtime_call_scoped(turn.Ptr, f.Ptr, id.Ptr, data, p, (nuint)values.Length, cancel.Ptr, &value, &e), e);
            return Owned(value);
        }
        finally { Return(data); }
    }
}
