namespace Kagari;

[AttributeUsage(AttributeTargets.Class)]
public sealed class KagariModuleAttribute(string path) : Attribute { public string Path => path; }
[AttributeUsage(AttributeTargets.Method)]
public sealed class KagariFnAttribute(string? name = null) : Attribute
{
    public string? Name => name;
    public bool Unique { get; set; }
}
[AttributeUsage(AttributeTargets.Method)]
public sealed class KagariAsyncFnAttribute(string? name = null) : Attribute { public string? Name => name; }
[AttributeUsage(AttributeTargets.Class)]
public sealed class KagariHostTypeAttribute(string? name = null) : Attribute { public string? Name => name; }
[AttributeUsage(AttributeTargets.Field)]
public sealed class KagariFieldAttribute(string? name = null) : Attribute
{
    public string? Name => name;
    public string? Prepare { get; set; }
}

public interface IKagariModule
{
    string ModulePath { get; }
    void Register(ModuleBuilder module);
}

public delegate Value Provider(NativeContext context, ReadOnlySpan<Value> args);
public delegate Task<Value> AsyncProvider(Value[] args, CancellationToken token);
public delegate void PendingProvider(Value[] args, Completer completion);

public sealed unsafe class ModuleBuilder : IDisposable
{
    private readonly Owner<KagariModuleBuilder> owner;
    public ModuleBuilder(string path)
    {
        using var args = new Inputs();
        owner = new(kagari_module_builder_new(args.Slice(path)), kagari_module_builder_free);
    }

    internal KagariModuleBuilder* Consume() => owner.Consume();
    public void Dispose() { lock (owner) owner.Dispose(); }

    public void AddFunction(string name, Signature signature, Provider provider, params Signature[] callbacks)
        => Register(name, signature, provider, (void*)Bridge.SyncPointer, false, callbacks);
    public void AddAsyncFunction(string name, Signature signature, AsyncProvider provider)
        => AddPendingFunction(name, signature, (args, done) => done.Run(provider, args));
    public void AddPendingFunction(string name, Signature signature, PendingProvider provider)
        => Register(name, signature, provider, (void*)Bridge.AsyncPointer, true, []);

    // Generated adapters have static lifetime. Native registration copies all descriptors.
    public void Register(string name, Signature signature, object target, void* callback, bool pending, Signature[] callbacks)
    {
        if (target == null) throw new ArgumentNullException(nameof(target));
        lock (owner)
        {
            using var module = owner.Acquire();
            using var args = new Inputs();
            var desc = new KagariFnDesc
            {
                name = args.Slice(name), signature = args.Describe(signature),
                callbacks = args.Pin(callbacks.Select(args.Describe).ToArray()), callback_count = (nuint)callbacks.Length
            };
            var data = Handles.Allocate(target);
            KagariError* e;
            var status = pending ? kagari_module_add_pending_fn(module.Ptr, &desc,
                (delegate* unmanaged[Cdecl]<void*, KagariVal*, nuint, KagariCancel*, KagariCompleter*, KagariError**, uint>)callback, data, Handles.Release, &e)
                : kagari_module_add_fn(module.Ptr, &desc,
                (delegate* unmanaged[Cdecl]<void*, KagariNativeCtx*, KagariVal*, nuint, KagariVal*, KagariError**, uint>)callback, data, Handles.Release, &e);
            Handles.Transfer(data, status, e);
        }
    }

    public void AddHostType(string name, params HostField[] fields)
    {
        lock (owner)
        {
            using var module = owner.Acquire();
            using var args = new Inputs();
            var entries = fields.Select(f => new KagariFieldDesc
            {
                name = args.Slice(f.Name), value_type = (uint)f.Kind,
                get = (delegate* unmanaged[Cdecl]<void*, KagariVal*, uint>)f.Get,
                prepare = (delegate* unmanaged[Cdecl]<void*, KagariVal, void**, uint>)f.Prepare,
                commit = (delegate* unmanaged[Cdecl]<void*, void*, void>)f.Commit,
                drop_prepared = f.Prepare == null ? null : Handles.Release
            }).ToArray();
            var type = new KagariHostTypeDesc { name = args.Slice(name), fields = args.Pin(entries), field_count = (nuint)entries.Length };
            KagariError* e;
            Check(kagari_module_add_host_type(module.Ptr, &type, &e), e);
        }
    }

    public void AddHostMethod(string receiver, string name, Signature signature, bool unique, void* callback)
    {
        lock (owner)
        {
            using var module = owner.Acquire();
            using var args = new Inputs();
            var method = new KagariHostMethodDesc
            {
                receiver = args.Slice(receiver), name = args.Slice(name), signature = args.Describe(signature),
                access = unique ? KAGARI_HOST_UNIQUE : KAGARI_HOST_SHARED, invoke = (delegate* unmanaged[Cdecl]<void*, KagariVal*, nuint, KagariVal*, uint>)callback
            };
            KagariError* e;
            Check(kagari_module_add_host_method(module.Ptr, &method, &e), e);
        }
    }
}

public readonly unsafe ref struct NativeContext(KagariNativeCtx* context)
{
    public bool IsCancelled => kagari_ctx_is_cancelled(context) != 0;
    public object? ActorData
    {
        get
        {
            var data = kagari_ctx_actor_data(context);
            return data == null ? null : Handles.Get<object>(data);
        }
    }
    public string CopyString(Value value)
    {
        KagariError* e;
        KagariBytes* bytes;
        Check(kagari_ctx_string_copy(context, value.Raw.payload.root, &bytes, &e), e);
        return Utf8.GetString(Copy(bytes));
    }
    public Value NewString(string value)
    {
        using var args = new Inputs();
        KagariError* e;
        KagariRoot root;
        Check(kagari_ctx_string_new(context, args.Slice(value), &root, &e), e);
        return new(Runtime.Handle(root));
    }
    public Root Retain(Value value)
    {
        var actor = Runtime.Current ?? throw new InvalidOperationException("Not inside an actor turn");
        if (value.Kind is not (Kind.Callback or Kind.Root)) throw new ArgumentException("Expected temporary root");
        KagariRoot root;
        KagariError* e;
        Check(kagari_ctx_root_retain(context, value.Raw.payload.root, &root, &e), e);
        return actor.Owned(Runtime.Handle(root, value.Kind)).Root;
    }
    public Value CallCallback(Value callback, params Value[] args)
    {
        var inputs = new KagariVal[args.Length];
        for (int i = 0; i < args.Length; ++i) inputs[i] = Encode(args[i]);
        KagariError* e;
        KagariVal result;
        fixed (KagariVal* p = inputs)
            Check(kagari_ctx_call_callback(context, callback.Raw.payload.root, p, (nuint)inputs.Length, &result, &e), e);
        return new(result);
    }
    internal KagariVal Encode(Value v) => v.Kind == Kind.String ? NewString(v.As<string>()).Raw : v.Raw;
}

public static unsafe class Bridge
{
    public static T Target<T>(void* data) => Handles.Get<T>(data);
    public static Value Input(KagariVal value) => new(value);
    public static KagariVal Scalar(Value value) => value.Kind <= Kind.Char ? value.Raw : throw new ArgumentException("Expected scalar");
    public static void* Prepare<T>(T value) where T : unmanaged => Handles.Allocate(value);
    public static uint Fail(KagariNativeCtx* ctx, Exception ex)
    {
        try
        {
            using var args = new Inputs();
            kagari_ctx_set_error(ctx, args.Slice(ex.Message));
        }
        catch { /* Fall back to status even if formatting the exception failed. */ }
        return (uint)Status.HostCallback;
    }

    public static uint Invoke(Provider callback, KagariNativeCtx* ctx, KagariVal* args, nuint count, KagariVal* result)
    {
        var context = new NativeContext(ctx);
        var values = new Value[checked((int)count)];
        for (int i = 0; i < values.Length; ++i) values[i] = new(args[i]);
        *result = context.Encode(callback(context, values));
        return 0;
    }

    public static uint Start(PendingProvider callback, KagariVal* args, nuint count, KagariCancel* cancel, KagariCompleter* ptr)
    {
        var values = new Value[checked((int)count)];
        for (int i = 0; i < values.Length; ++i)
            values[i] = args[i].tag == (uint)Kind.Bytes ? Text(args[i].payload.bytes) : new Value(args[i]);
        var done = new Completer(ptr, cancel);
        try { callback(values, done); }
        catch (Exception ex)
        {
            try { done.Reject(ex.Message); }
            finally { done.Dispose(); }
        }
        return 0;
    }

#if UNITY_5_3_OR_NEWER
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate uint SyncFn(void* data, KagariNativeCtx* ctx, KagariVal* args, nuint count, KagariVal* result, KagariError** error);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate uint AsyncFn(void* data, KagariVal* args, nuint count, KagariCancel* token, KagariCompleter* done, KagariError** error);
    private static readonly SyncFn KeepSync = Sync;
    private static readonly AsyncFn KeepAsync = Async;
    internal static nint SyncPointer => Marshal.GetFunctionPointerForDelegate(KeepSync);
    internal static nint AsyncPointer => Marshal.GetFunctionPointerForDelegate(KeepAsync);
    [AOT.MonoPInvokeCallback(typeof(SyncFn))]
#else
    internal static nint SyncPointer => (nint)(delegate* unmanaged[Cdecl]<void*, KagariNativeCtx*, KagariVal*, nuint, KagariVal*, KagariError**, uint>)&Sync;
    internal static nint AsyncPointer => (nint)(delegate* unmanaged[Cdecl]<void*, KagariVal*, nuint, KagariCancel*, KagariCompleter*, KagariError**, uint>)&Async;
    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
#endif
    private static uint Sync(void* data, KagariNativeCtx* ctx, KagariVal* args, nuint count, KagariVal* result, KagariError** error)
    {
        try { return Invoke(Target<Provider>(data), ctx, args, count, result); }
        catch (Exception ex) { return Fail(ctx, ex); }
    }

#if UNITY_5_3_OR_NEWER
    [AOT.MonoPInvokeCallback(typeof(AsyncFn))]
#else
    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
#endif
    private static uint Async(void* data, KagariVal* args, nuint count, KagariCancel* token, KagariCompleter* done, KagariError** error)
    {
        try { return Start(Target<PendingProvider>(data), args, count, token, done); }
        catch { return (uint)Status.HostCallback; }
    }
}
