using System.Runtime.CompilerServices;
using System.Text;
using Kagari.Native;

namespace Kagari.Tests;

public class Values
{
    [Fact]
    public unsafe void ScalarsAndCheckedBinding()
    {
        Assert.Equal(16, sizeof(KagariRoot));
        Assert.Equal(24, sizeof(KagariVal));
        using var engine = Build();
        using var p = engine.LoadBytes(Artifact("values.kbc"));
        using var rt = p.CreateRuntime();
        Assert.Null(p.TryBind("missing"));
        Fails(Status.Bind, () => p.Bind("missing"));
        Fails(Status.Bind, () => p.TryBind("echo_i32", new(Kind.I32, Kind.Bool)));
        Fails(Status.Bind, () => p.TryBind("echo_i32", kind: CallKind.Async));
        using var optional = p.TryBind("echo_i32");
        Assert.Equal(Kind.I32, optional!.Signature.Result);
        Assert.Equal(Kind.I32, Assert.Single(optional.Signature.Parameters));
        Value[] cases = [Value.Unit, true, false, sbyte.MinValue, short.MinValue, int.MinValue, long.MinValue,
            byte.MaxValue, ushort.MaxValue, uint.MaxValue, ulong.MaxValue, -13.25f, -0f, 1.0000000000000002, -0d, new Rune(0x10ffff)];
        foreach (var value in cases)
        {
            using var echo = p.Bind("echo_" + value.Kind.ToString().ToLowerInvariant(), new(value.Kind, value.Kind));
            var result = rt.Call(echo, [value]);
            Assert.Equal(value.Kind, result.Kind);
            Assert.Equal(value.As<object>(), result.As<object>());
            if (value.Kind == Kind.F32) Assert.Equal(BitConverter.SingleToInt32Bits(value.As<float>()), BitConverter.SingleToInt32Bits(result.As<float>()));
            if (value.Kind == Kind.F64) Assert.Equal(BitConverter.DoubleToInt64Bits(value.As<double>()), BitConverter.DoubleToInt64Bits(result.As<double>()));
        }
        using var echoString = p.Bind("echo_string", new(Kind.String, Kind.String));
        using var root = rt.NewString("a\0猫");
        using var copy = rt.Call(echoString, [root]);
        root.Dispose();
        Assert.Equal("a\0猫", copy.As<string>());
        Assert.Throws<ObjectDisposedException>(() => rt.Call(echoString, [root]));
        Assert.Throws<EncoderFallbackException>(() => rt.NewString("\ud800"));
        using var tight = p.CreateRuntime(limits: new(Standard.StackBytes, 12 << 10));
        using var large = tight.NewString(new string('x', 8192));
        Fails(Status.RuntimeFault, () => tight.NewString(new string('y', 8192)));
        using var save = p.Bind("save");
        using var saved = tight.Call(save, [large]);
        using var entry = tight.RunEntry();
        Assert.Equal(large.CopyString(), entry.Value.As<string>());
    }

    [Fact]
    public void RootsAreNominalAndActorLocal()
    {
        using var engine = Build();
        using var p = engine.LoadBytes(Artifact("values.kbc"));
        using var a = p.CreateRuntime();
        using var b = p.CreateRuntime();
        using var make = p.Bind("player", new(Kind.Struct));
        using var team = p.Bind("team");
        using var f = p.Bind("f", new(Kind.I32, Kind.Struct, Kind.Struct));
        using var player = a.Call(make);
        using var other = b.Call(make);
        Assert.Equal(other.Raw.payload.root.slot, player.Raw.payload.root.slot);
        Assert.NotEqual(other.Raw.payload.root.actor_id, player.Raw.payload.root.actor_id);
        Fails(Status.InvalidState, () => b.Call(f, [player, player]));
        using var wrong = a.Call(team);
        Fails(Status.InvalidArgument, () => a.Call(f, [player, wrong]));
        Assert.Equal(41, a.Call(f, [player, player]).As<int>());
        using var clone = player.Root.Clone();
        Assert.Equal(42, a.Call(f, [clone, player]).As<int>());
        player.Dispose();
        player.Dispose();
        Assert.Equal(43, a.Call(f, [clone, clone]).As<int>());
        using var profile = p.Bind("profile");
        using var obj = a.Call(profile);
        Assert.Equal(7, obj.Root.GetField("rank").As<int>());
        Assert.Equal(Kind.Unit, obj.Root.GetField("empty").Kind);
        using var name = obj.Root.GetField("name");
        using var owner = obj.Root.GetField("owner");
        Fails(Status.Bind, () => obj.Root.GetField("private_id"));
        Fails(Status.Unsupported, () => obj.Root.GetField("history"));
        obj.Dispose();
        Assert.Equal("Kagari", name.As<string>());
        Assert.Equal(40, owner.Root.GetField("score").As<int>());
        a.Dispose();
        Assert.Throws<ObjectDisposedException>(() => name.As<string>());
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static KagariRoot Forget(Runtime actor) => actor.NewString("orphan").Raw.payload.root;

    [Fact]
    public void FinalizerOnlyQueuesUntilNextTurn()
    {
        using var engine = Build();
        using var p = engine.LoadBytes(Artifact("values.kbc"));
        using var rt = p.CreateRuntime();
        var before = Forget(rt);
        GC.Collect();
        GC.WaitForPendingFinalizers();
        Assert.Equal(before, Assert.Single(rt.Orphans));
        using var next = rt.NewString("live");
        Assert.Empty(rt.Orphans);
        Assert.Equal(before.slot, next.Raw.payload.root.slot);
        Assert.True(next.Raw.payload.root.generation > before.generation);
    }

    [Fact]
    public void Cancellation()
    {
        using var engine = Build();
        using var p = engine.LoadBytes(Artifact("values.kbc"));
        using var rt = p.CreateRuntime();
        using var spin = p.Bind("spin");
        using var started = p.Bind("started");
        Fails(Status.Cancelled, () => rt.Call(spin, [3], new(true)));
        Assert.False(rt.Call(started).As<bool>());
        if (Full)
        {
            using var cts = new CancellationTokenSource(60);
            Fails(Status.Cancelled, () => rt.Call(spin, [100_000_000], cts.Token));
            Assert.True(rt.Call(started).As<bool>());
        }
        Assert.Equal(3, rt.Call(spin, [3]).As<int>());
    }

    [SourceFact]
    public void NumericLoans()
    {
        using var engine = Build();
        using var p = engine.CompileSource(Source("array"));
        using var rt = p.CreateRuntime();
        void Visit<T>(string name, T first, T second) where T : unmanaged
        {
            using var make = p.Bind(name, new(Kind.Array));
            using var array = rt.Call(make);
            array.Root.Write<T>(span =>
            {
                Assert.Equal(second, span[1]);
                span[1] = span[0];
            });
            array.Root.Read<T>(span => Assert.Equal(new T[] { first, first }, span.ToArray()));
        }
        Visit<sbyte>("signed8", -1, 2); Visit<short>("signed16", -1, 2);
        Visit<int>("signed32", -1, 2); Visit<long>("signed64", -1, 2);
        Visit<byte>("unsigned8", 1, 2); Visit<ushort>("unsigned16", 1, 2);
        Visit<uint>("unsigned32", 1, 2); Visit<ulong>("unsigned64", 1, 2);
        Visit<float>("float32", 1.5f, 2.5f); Visit<double>("float64", 1.5, 2.5);
        using var empty = p.Bind("empty_array");
        using var zero = rt.Call(empty);
        zero.Root.Read<int>(s => { Assert.Equal(0, s.Length); Fails(Status.InvalidState, rt.Dispose); });
        using var entry = rt.RunEntry();
        var root = entry.Value.Root;
        Fails(Status.InvalidArgument, () => root.Read<float>(_ => { }));
        Fails(Status.HostCallback, () => root.Write<int>(s => { s[1] = 41; throw new Exception(); }));
        root.Read<int>(s =>
        {
            Assert.Equal(41, s[1]);
            Fails(Status.InvalidState, () => root.Write<int>(_ => { }));
            Fails(Status.InvalidState, () => rt.Call(empty));
        });
        using var update = p.Bind("update");
        Assert.Equal(42, rt.Call(update, [root, root]).As<int>());
    }
}
