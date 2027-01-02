using Kagari;

if (args.Length != 1) throw new ArgumentException("Pass the repository root");
string Fixture(string name) => File.ReadAllText(Path.Combine(args[0], "crates/kagari-capi/tests/fixtures", name + ".kgr"));
using var builder = new EngineBuilder();
using var engine = builder.AddModule(new Game()).Build();
using var program = engine.LoadBytes(File.ReadAllBytes(Path.Combine(args[0], "target/ffi01/provider.kbc")));
using var greet = program.Bind("greet", new Signature(Kind.String));
using var runtime = program.CreateRuntime("!");
using var greeting = runtime.Call(greet);
if (greeting.As<string>() != "hello!") throw new InvalidOperationException("Generated provider failed");
if (Engine.Capabilities.HasFlag(Capabilities.Source))
{
    using var asyncBuilder = new EngineBuilder();
    using var rpc = asyncBuilder.AddModule(new Rpc()).Build();
    using var script = rpc.CompileSource(Fixture("async"));
    using var fetch = script.Bind("fetch", kind: CallKind.Async);
    using var actor = script.CreateRuntime();
    if (await actor.CallAsync<int>(fetch, [1]).WaitAsync(TimeSpan.FromSeconds(10)) != 42)
        throw new InvalidOperationException("Generated async provider failed");

    using var module = new ModuleBuilder("game");
    Actor.RegisterHostType(module);
    Meter.RegisterHostType(module);
    using var hostBuilder = new EngineBuilder();
    using var host = hostBuilder.AddModule(module).Build();
    using var objects = host.CompileSource(Fixture("host"));
    using var type = objects.BindHostType("game::Actor");
    using var update = objects.Bind("update", kind: CallKind.Scoped);
    using var world = objects.CreateRuntime();
    if (world.CallScoped(update, type, new Actor(), [40]).As<int>() != 42)
        throw new InvalidOperationException("Generated object adapter failed");
    using var arrays = host.CompileSource(Fixture("array"));
    using var make = arrays.Bind("float32");
    using var heap = arrays.CreateRuntime();
    using var samples = heap.Call(make);
    samples.Root.Write<float>(s => s[0] = 42);
    samples.Root.Read<float>(s => { if (s[0] != 42) throw new InvalidOperationException(); });
}
Console.WriteLine($"Kagari NativeAOT smoke passed ({Engine.Capabilities})");

[KagariModule("game")]
partial class Game
{
    [KagariFn("decorate")]
    private string Decorate(NativeContext ctx, string value) => value + ctx.ActorData;
}

[KagariModule("game")]
partial class Rpc
{
    [KagariAsyncFn("request")]
    private async Task<int> Request(int id, CancellationToken token)
    {
        await Task.Delay(10, token);
        return 40 + id;
    }

    [KagariAsyncFn("translate")]
    private Task<string> Translate(string text) => Task.FromResult(text);
}

[KagariHostType]
partial class Actor
{
    [KagariField("hp")] private int hp;
    [KagariFn("read")] private int Read() => hp;
    [KagariFn("add", Unique = true)] private void Add(int value) => hp += value;
}

[KagariHostType]
partial class Meter
{
    [KagariFn("read")] private int Read() => 100;
}
