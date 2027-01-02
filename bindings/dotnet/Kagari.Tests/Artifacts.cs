global using Xunit;
global using static Kagari.Tests.Artifacts;
using Kagari.Native;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

[assembly: CollectionBehavior(DisableTestParallelization = true)]

namespace Kagari.Tests;

internal static class Artifacts
{
    private static string Repository([CallerFilePath] string path = "") => Path.GetFullPath(Path.Combine(Path.GetDirectoryName(path)!, "../../.."));
    internal static readonly string Repo = Repository();
    internal static readonly string Variant = Environment.GetEnvironmentVariable("KAGARI_VARIANT") ?? "full";
    internal static readonly bool Full = Variant == "full";
    internal static readonly Limits Standard = new(8 << 20, 64 << 20);
    internal static readonly TimeSpan Deadline = TimeSpan.FromSeconds(12);

    [ModuleInitializer]
    internal static void Init()
    {
        var filename = OperatingSystem.IsWindows() ? "kagari_capi.dll" : OperatingSystem.IsMacOS() ? "libkagari_capi.dylib" : "libkagari_capi.so";
        var library = Path.Combine(Repo, "target/bindings", Variant, filename);
        var handle = NativeLibrary.Load(library);
        NativeLibrary.SetDllImportResolver(typeof(NativeMethods).Assembly,
            (name, _, _) => name == "kagari_capi" ? handle : 0);
    }

    internal static byte[] Artifact(string name) => File.ReadAllBytes(Path.Combine(Repo, "target/ffi01", name));
    internal static string Fixture(string name) => Path.Combine(Repo, "crates/kagari-capi/tests/fixtures", name + ".kgr");
    internal static string Source(string name) => File.ReadAllText(Fixture(name));
    internal static Engine Build()
    {
        using var builder = new EngineBuilder();
        return builder.SetJit(JitMode.Off).SetLimits(Standard).RequirePatchSupport().Build();
    }
    internal static KagariException Fails(Status expected, Action action)
    {
        var error = Assert.Throws<KagariException>(action);
        Assert.Equal(expected, error.Status);
        Assert.NotEmpty(error.Message);
        return error;
    }
}

internal sealed class SourceFactAttribute : FactAttribute
{
    public SourceFactAttribute()
    {
        if (!Full) Skip = "Source-only C fixture; runtime-only rejection covered separately";
    }
}
