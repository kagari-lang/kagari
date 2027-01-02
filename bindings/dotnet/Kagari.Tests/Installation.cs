using System.Text;

namespace Kagari.Tests;

public class Installation
{
    [Fact]
    public void ConfigurationAndPackages()
    {
        Assert.Equal(1u, Engine.AbiVersion);
        Assert.Equal(Full ? (Capabilities)15 : 0, Engine.Capabilities);
        using var builder = new EngineBuilder();
        Fails(Status.InvalidArgument, () => builder.SetJit((JitMode)99));
        Fails(Status.InvalidArgument, () => builder.EnableStd((Std)128));
        if (Full) builder.SetJit(JitMode.Tiered).SetJit(JitMode.Eager).EnableStd(Std.All);
        else
        {
            Fails(Status.Unsupported, () => builder.SetJit(JitMode.Eager));
            Fails(Status.Unsupported, () => builder.EnableStd(Std.All));
        }
        using var original = builder.Build();
        Assert.Throws<ObjectDisposedException>(() => builder.Build());
        using var engine = original.Clone();
        original.Dispose();
        using var app = engine.LoadBytes(Artifact("graph.kapp"));
        var root = Artifact("graph-0.kbc");
        Fails(Status.Verify, () => engine.LoadPackage(root, []));
        Fails(Status.Verify, () => engine.LoadBytes([]));
        using var package = engine.LoadPackage(root, [Artifact("graph-3.kbc"), Artifact("graph-2.kbc"), Artifact("graph-1.kbc")]);
        using var a = app.CreateRuntime();
        using var b = package.CreateRuntime(limits: Standard, fixedRevision: true);
        using var score = package.Bind("score", new(Kind.I32));
        package.Dispose();
        Assert.Equal(42, a.RunEntry().Value.As<int>());
        Assert.Equal(42, b.RunEntry().Value.As<int>());
        Assert.Equal(42, b.Call(score).As<int>());
        Fails(Status.InvalidState, () => a.Call(score));
    }

    [Fact]
    public void EntryAndSourceCapabilities()
    {
        using var engine = Build();
        using var program = engine.LoadBytes(Artifact("entry.kbc"));
        using var actor = program.CreateRuntime();
        using var ok = actor.RunEntry();
        Assert.False(ok.IsScriptError);
        Assert.Equal(42, ok.Value.As<int>());
        using var rejected = actor.RunEntry();
        Assert.True(rejected.IsScriptError);
        Assert.Equal("rejected", rejected.Value.As<string>());
        Fails(Status.RuntimeFault, () => actor.RunEntry());
        Assert.Equal(1, actor.RunEntry().Value.As<int>());
        var dir = Path.Combine(Repo, "target/bindings/dotnet/.kagari-host");
        var declarations = Path.Combine(dir, "declarations");
        if (!Full)
        {
            Fails(Status.Unsupported, () => engine.ExportDeclarations(declarations));
            Fails(Status.Unsupported, () => engine.CompileFile(Fixture("v1")));
            Fails(Status.Unsupported, () => engine.CompileSource(Source("v1")));
            Fails(Status.Unsupported, () => program.ReloadSource(Source("v2")));
            return;
        }
        engine.ExportDeclarations(declarations);
        Assert.NotEmpty(File.ReadAllBytes(Path.Combine(dir, "std-profile.toml")));
        using var file = engine.CompileFile(Fixture("v1"));
        using var rt = file.CreateRuntime();
        using var version = file.Bind("version");
        Assert.Equal(1, rt.Call(version).As<int>());
        Fails(Status.Compile, () => engine.CompileSource("pub fn ("));
    }

    [Fact]
    public void BinaryPatch() => Updates(false);

    [SourceFact]
    public void SourceThenBinaryPatch() => Updates(true);

    private static void Updates(bool source)
    {
        using var engine = Build();
        using var p = source ? engine.CompileSource(Source("v1")) : engine.LoadBytes(Artifact("v2.kbc"));
        using var alias = p.Clone();
        using var foreign = engine.LoadBytes(Artifact("v2.kbc"));
        using var live = p.CreateRuntime();
        using var frozen = p.CreateRuntime(fixedRevision: true);
        using var version = p.Bind("version", new(Kind.I32));
        using var saved = p.Bind("saved");
        Assert.Equal(source ? 1 : 2, live.Call(version).As<int>());
        Assert.Equal(source ? 11 : 22, live.Call(saved).As<int>());
        if (source)
        {
            Fails(Status.Compile, () => alias.ReloadSource("pub fn ("));
            Assert.Equal(1, live.Call(version).As<int>());
            alias.ReloadSource(Source("v2"));
            Assert.Equal(12, live.Call(saved).As<int>());
        }
        var prefix = source ? "reloaded" : "loaded";
        var before = Artifact(prefix + ".predecessor");
        Assert.Equal(before, p.PatchPredecessor());
        var patch = Artifact(prefix + ".patch");
        var id = Encoding.UTF8.GetString(Artifact("owner"));
        ModuleIdentity[] owners = [new(id)];
        p.PreparePatch(patch, owners).Dispose();
        Fails(Status.ReloadConflict, () => p.PreparePatch(patch, [new("bogus::package")]));
        Fails(Status.ReloadConflict, () => p.PreparePatch(patch, [new(id, "wrong")]));
        Fails(Status.ReloadConflict, () => p.PreparePatch(patch, []));
        Fails(Status.InvalidArgument, () => p.PreparePatch(patch, [new(id, Enumerable.Repeat("a", 65).ToArray())]));
        Fails(Status.ReloadConflict, () => p.PreparePatch(Artifact("v2.kbc"), owners));
        using var wrong = p.PreparePatch(patch, owners);
        Fails(Status.ReloadConflict, () => foreign.Publish(wrong));
        Assert.Throws<ObjectDisposedException>(() => p.Publish(wrong));
        Fails(Status.Cancelled, () => p.PreparePatch(patch, owners, new(true)));
        using var cancelled = p.PreparePatch(patch, owners);
        Fails(Status.Cancelled, () => alias.Publish(cancelled, new(true)));
        Assert.Equal(before, p.PatchPredecessor());
        Assert.Equal(2, live.Call(version).As<int>());
        using var stale = p.PreparePatch(patch, owners);
        using var winner = p.PreparePatch(patch, owners);
        alias.Publish(winner);
        Fails(Status.ReloadConflict, () => p.Publish(stale));
        Assert.NotEqual(before, p.PatchPredecessor());
        if (source) Fails(Status.InvalidState, () => p.ReloadSource(Source("v2")));
        Assert.Equal(3, live.Call(version).As<int>());
        Assert.Equal(source ? 13 : 23, live.Call(saved).As<int>());
        Assert.Equal(source ? 1 : 2, frozen.Call(version).As<int>());
    }
}
