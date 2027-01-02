namespace Kagari;

public enum CallKind : uint { Sync = KAGARI_CALL_SYNC, Async = KAGARI_CALL_ASYNC, Scoped = KAGARI_CALL_SCOPED }
public enum Kind : uint
{
    Unit = KAGARI_VAL_UNIT, Bool = KAGARI_VAL_BOOL, Char = KAGARI_VAL_CHAR,
    I8 = KAGARI_VAL_I8, I16 = KAGARI_VAL_I16, I32 = KAGARI_VAL_I32, I64 = KAGARI_VAL_I64,
    U8 = KAGARI_VAL_U8, U16 = KAGARI_VAL_U16, U32 = KAGARI_VAL_U32, U64 = KAGARI_VAL_U64,
    F32 = KAGARI_VAL_F32, F64 = KAGARI_VAL_F64,
    Root = KAGARI_VAL_ROOT, Host = KAGARI_VAL_HOST_OBJ, Callback = KAGARI_VAL_CALLBACK,
    String = KAGARI_TYPE_STRING, Struct = KAGARI_TYPE_STRUCT, Array = KAGARI_TYPE_ARRAY, Bytes = KAGARI_VAL_BYTES
}
public sealed record Signature(Kind Result, params Kind[] Parameters);
public sealed record ModuleIdentity(string PackageId, params string[] Segments);

public sealed unsafe class Function : IDisposable
{
    internal readonly Owner<KagariFunc> Owner;
    internal Function(KagariFunc* func) => Owner = new(func, kagari_func_free);
    public Signature Signature
    {
        get
        {
            using var f = Owner.Acquire();
            var parameters = new Kind[checked((int)kagari_func_param_count(f.Ptr))];
            for (int i = 0; i < parameters.Length; ++i) parameters[i] = (Kind)kagari_func_param_type(f.Ptr, (nuint)i);
            return new((Kind)kagari_func_return_type(f.Ptr), parameters);
        }
    }
    public void Dispose() => Owner.Dispose();
}

public sealed unsafe class PreparedUpdate : IDisposable
{
    internal readonly Owner<KagariPreparedUpdate> Owner;
    internal PreparedUpdate(KagariPreparedUpdate* draft) => Owner = new(draft, kagari_prepared_update_free);
    public void Dispose() { lock (Owner) Owner.Dispose(); }
}

public sealed unsafe class SharedProgram : IDisposable
{
    private readonly Owner<KagariSharedProgram> owner;
    internal SharedProgram(KagariSharedProgram* ptr) => owner = new(ptr, kagari_program_free);
    public SharedProgram Clone()
    {
        using var program = owner.Acquire();
        return new(kagari_program_clone(program.Ptr));
    }

    public Runtime CreateRuntime(object? actorData = null, Limits? limits = null, bool fixedRevision = false)
    {
        using var program = owner.Acquire();
        var native = limits.GetValueOrDefault().Native;
        void* data = Handles.Allocate(actorData);
        var rt = kagari_program_create_runtime(program.Ptr, limits.HasValue ? &native : null,
            (byte)(fixedRevision ? 1 : 0), data, Handles.Release);
        if (rt == null) Handles.Free(data);
        return new(rt);
    }

    public Function Bind(string path, Signature? signature = null, CallKind kind = CallKind.Sync) => BindCore(path, signature, kind, false)!;
    public Function? TryBind(string path, Signature? signature = null, CallKind kind = CallKind.Sync) => BindCore(path, signature, kind, true);

    private Function? BindCore(string path, Signature? signature, CallKind kind, bool optional)
    {
        using var program = owner.Acquire();
        using var args = new Inputs();
        var name = args.Slice(path);
        var sig = signature == null ? default : args.Describe(signature);
        var expected = signature == null ? null : &sig;
        KagariFunc* f;
        KagariError* error;
        var status = optional ? kagari_program_try_bind_func(program.Ptr, name, (uint)kind, expected, &f, &error)
                              : kagari_program_bind_func(program.Ptr, name, (uint)kind, expected, &f, &error);
        Check(status, error);
        return f == null ? null : new(f);
    }

    public HostType BindHostType(string path)
    {
        using var program = owner.Acquire();
        using var args = new Inputs();
        KagariHostTypeId* id;
        KagariError* error;
        Check(kagari_program_bind_host_type(program.Ptr, args.Slice(path), &id, &error), error);
        return new(id);
    }

    public void ReloadSource(string source, CancellationToken token = default)
    {
        using var program = owner.Acquire();
        using var args = new Inputs();
        using var cancel = new Cancellation(token);
        KagariError* error;
        Check(kagari_program_reload_source(program.Ptr, args.Slice(source), cancel.Ptr, &error), error);
    }

    public byte[]? PatchPredecessor()
    {
        using var program = owner.Acquire();
        KagariBytes* bytes;
        KagariError* error;
        Check(kagari_program_patch_predecessor(program.Ptr, &bytes, &error), error);
        return bytes == null ? null : Copy(bytes);
    }

    public PreparedUpdate PreparePatch(byte[] patch, ModuleIdentity[] owners, CancellationToken token = default)
    {
        using var program = owner.Acquire();
        using var args = new Inputs();
        using var cancel = new Cancellation(token);
        var identities = owners.Select(id => new KagariModuleIdentity
        {
            package_id = args.Slice(id.PackageId),
            segments = args.Pin(id.Segments.Select(args.Slice).ToArray()),
            segment_count = (nuint)id.Segments.Length
        }).ToArray();
        KagariPreparedUpdate* draft;
        KagariError* error;
        Check(kagari_program_prepare_patch(program.Ptr, args.Slice(patch), args.Pin(identities),
            (nuint)identities.Length, cancel.Ptr, &draft, &error), error);
        return new(draft);
    }

    public void Publish(PreparedUpdate draft, CancellationToken token = default)
    {
        using var program = owner.Acquire();
        using var cancel = new Cancellation(token);
        KagariError* error;
        Check(kagari_program_publish(program.Ptr, draft.Owner.Consume(), cancel.Ptr, &error), error);
    }

    public void Dispose() => owner.Dispose();
}
