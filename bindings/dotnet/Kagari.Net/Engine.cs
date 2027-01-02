namespace Kagari;

[Flags]
public enum Capabilities : uint
{
    Source = KAGARI_CAP_SOURCE, Jit = KAGARI_CAP_JIT,
    Stdlib = KAGARI_CAP_STDLIB, Cancellation = KAGARI_CAP_CANCELLATION
}

[Flags]
public enum Std : uint
{
    None = 0, Collections = KAGARI_STD_COLLECTIONS, Math = KAGARI_STD_MATH, Random = KAGARI_STD_RANDOM,
    Json = KAGARI_STD_JSON, IO = KAGARI_STD_IO, Debug = KAGARI_STD_DEBUG, All = KAGARI_STD_ALL
}

public enum JitMode : uint { Off = KAGARI_JIT_OFF, Eager = KAGARI_JIT_EAGER, Tiered = KAGARI_JIT_TIERED }
public readonly record struct Limits(nuint StackBytes, nuint HeapBytes)
{
    internal KagariRuntimeLimits Native => new() { max_stack_bytes = StackBytes, max_heap_bytes = HeapBytes };
}

public sealed unsafe class EngineBuilder : IDisposable
{
    private readonly Owner<KagariEngineBuilder> owner;

    public EngineBuilder()
    {
        if (Engine.AbiVersion != KAGARI_CAPI_ABI_VERSION) throw new NotSupportedException("Unsupported Kagari C ABI");
        owner = new(kagari_engine_builder_new(), kagari_engine_builder_free);
    }

    private delegate uint Configure(KagariEngineBuilder* builder, KagariError** error);
    private EngineBuilder Set(Configure configure)
    {
        lock (owner)
        {
            using var b = owner.Acquire();
            KagariError* error;
            Check(configure(b.Ptr, &error), error);
            return this;
        }
    }

    public EngineBuilder SetJit(JitMode mode) => Set((b, e) => kagari_engine_builder_set_jit(b, (uint)mode, e));
    public EngineBuilder EnableStd(Std groups) => Set((b, e) => kagari_engine_builder_enable_std(b, (uint)groups, e));
    public EngineBuilder RequirePatchSupport(bool required = true) => Set((b, e) => kagari_engine_builder_require_patch_support(b, (byte)(required ? 1 : 0), e));
    public EngineBuilder SetLimits(Limits limits) => Set((b, e) =>
    {
        var native = limits.Native;
        return kagari_engine_builder_set_limits(b, &native, e);
    });

    public EngineBuilder AddModule(ModuleBuilder module) => Set((b, e) => kagari_engine_builder_add_module(b, module.Consume(), e));
    public EngineBuilder AddModule(IKagariModule provider)
    {
        using var module = new ModuleBuilder(provider.ModulePath);
        provider.Register(module);
        return AddModule(module);
    }

    public Engine Build()
    {
        KagariEngine* engine;
        KagariError* error;
        Check(kagari_engine_build(owner.Consume(), &engine, &error), error);
        return new(engine);
    }

    public void Dispose() { lock (owner) owner.Dispose(); }
}

public sealed unsafe class Engine : IDisposable
{
    private readonly Owner<KagariEngine> owner;
    internal Engine(KagariEngine* ptr) => owner = new(ptr, kagari_engine_free);
    public static uint AbiVersion => kagari_abi_version();
    public static Capabilities Capabilities => (Capabilities)kagari_capabilities();
    public Engine Clone()
    {
        using var engine = owner.Acquire();
        return new(kagari_engine_clone(engine.Ptr));
    }

    public void ExportDeclarations(string directory = ".kagari-host/declarations")
    {
        using var engine = owner.Acquire();
        using var inputs = new Inputs();
        KagariError* error;
        Check(kagari_engine_export_declarations(engine.Ptr, inputs.Slice(directory), &error), error);
    }

    private delegate uint Install(KagariEngine* engine, KagariSlice input, KagariCancel* cancel, KagariSharedProgram** program, KagariError** error);
    private SharedProgram Load(Install install, byte[] input, CancellationToken token)
    {
        using var engine = owner.Acquire();
        using var args = new Inputs();
        using var cancel = new Cancellation(token);
        KagariSharedProgram* program;
        KagariError* error;
        Check(install(engine.Ptr, args.Slice(input), cancel.Ptr, &program, &error), error);
        return new(program);
    }

    public SharedProgram CompileSource(string source, CancellationToken token = default) => Load(kagari_engine_compile_source, Utf8.GetBytes(source), token);
    public SharedProgram CompileFile(string file, CancellationToken token = default) => Load(kagari_engine_compile_file, Utf8.GetBytes(file), token);
    public SharedProgram LoadBytes(byte[] artifact, CancellationToken token = default) => Load(kagari_engine_load_bytes, artifact, token);
    public SharedProgram LoadPackage(byte[] root, byte[][] companions, CancellationToken token = default)
    {
        using var args = new Inputs();
        var slices = companions.Select(args.Slice).ToArray();
        return Load((e, s, c, p, error) => kagari_engine_load_package(e, s, args.Pin(slices), (nuint)slices.Length, c, p, error), root, token);
    }

    public void Dispose() => owner.Dispose();
}
