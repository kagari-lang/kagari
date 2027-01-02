#if UNITY_5_3_OR_NEWER
using Rune = Kagari.UnicodeScalar;
#endif

namespace Kagari;

public readonly record struct Unit;

// A copy borrows the same lease. Clone the root for independent ownership.
public readonly struct Value : IDisposable
{
    internal readonly KagariVal Raw;
    private readonly object? reference;
    internal Value(KagariVal raw, object? reference = null) => (Raw, this.reference) = (raw, reference);
    public Kind Kind => (Kind)Raw.tag;
    public Root Root => reference as Root ?? throw new InvalidCastException("Not an owned root");
    public void Dispose() => (reference as Root)?.Dispose();
    public static Value Unit => default;
    public static implicit operator Value(Root value) => new(value.Raw, value);
    public static implicit operator Value(string value) => new(new() { tag = (uint)Kind.String }, value ?? throw new ArgumentNullException(nameof(value)));
    public static implicit operator Value(Unit value) => default;
    public static implicit operator Value(bool value) => Unsigned(Kind.Bool, value ? 1UL : 0);
    public static implicit operator Value(Rune value) => Unsigned(Kind.Char, (uint)value.Value);
    public static implicit operator Value(char value) => new Rune(value);
    public static implicit operator Value(sbyte value) => Signed(Kind.I8, value);
    public static implicit operator Value(short value) => Signed(Kind.I16, value);
    public static implicit operator Value(int value) => Signed(Kind.I32, value);
    public static implicit operator Value(long value) => Signed(Kind.I64, value);
    public static implicit operator Value(byte value) => Unsigned(Kind.U8, value);
    public static implicit operator Value(ushort value) => Unsigned(Kind.U16, value);
    public static implicit operator Value(uint value) => Unsigned(Kind.U32, value);
    public static implicit operator Value(ulong value) => Unsigned(Kind.U64, value);
    public static implicit operator Value(float value) => new(new() { tag = (uint)Kind.F32, payload = new() { f32 = value } });
    public static implicit operator Value(double value) => new(new() { tag = (uint)Kind.F64, payload = new() { f64 = value } });
    private static Value Signed(Kind kind, long value) => new(new() { tag = (uint)kind, payload = new() { i64 = value } });
    private static Value Unsigned(Kind kind, ulong value) => new(new() { tag = (uint)kind, payload = new() { u64 = value } });

    public T As<T>()
    {
        var p = Raw.payload;
        object result = Kind switch
        {
            Kind.Unit => default(Unit), Kind.Bool => p.u64 != 0,
            Kind.Char when typeof(T) == typeof(char) => checked((char)p.u64),
            Kind.Char => new Rune((int)p.u64),
            Kind.I8 => (sbyte)p.i64, Kind.I16 => (short)p.i64, Kind.I32 => (int)p.i64, Kind.I64 => p.i64,
            Kind.U8 => (byte)p.u64, Kind.U16 => (ushort)p.u64, Kind.U32 => (uint)p.u64, Kind.U64 => p.u64,
            Kind.F32 => p.f32, Kind.F64 => p.f64, Kind.String => (string)reference!,
            _ when typeof(T) == typeof(string) => Root.CopyString(),
            _ => Root
        };
        return (T)result;
    }

    internal KagariVal Argument(Runtime actor)
    {
        if (Kind is Kind.Host or Kind.Callback or Kind.Root) return Root.Require(actor);
        if (Kind == Kind.String) throw new ArgumentException("Create a String root on the destination actor");
        return Raw;
    }
}

public class Root : IDisposable
{
    internal readonly Runtime Actor;
    internal readonly KagariVal Raw;
    private int disposed;
    internal Root(Runtime actor, KagariVal raw) => (Actor, Raw) = (actor, raw);

    internal KagariVal Require(Runtime actor)
    {
        if (Volatile.Read(ref disposed) != 0) throw new ObjectDisposedException(nameof(Root));
        if (actor != Actor) throw new KagariException(Status.InvalidState, "Foreign actor root");
        return Raw;
    }

    public Root Clone() => Actor.Clone(this);
    public string CopyString() => Actor.CopyString(this);
    public Value GetField(string name) => Actor.GetField(this, name);
    public void Read<T>(ReadVisitor<T> visitor) where T : unmanaged => Actor.Visit(this, visitor, null);
    public void Write<T>(WriteVisitor<T> visitor) where T : unmanaged => Actor.Visit(this, null, visitor);

    ~Root() => Actor.Orphans.Enqueue(Raw.payload.root);

    public void Dispose()
    {
        if (Interlocked.Exchange(ref disposed, 1) != 0) return;
        GC.SuppressFinalize(this);
        Actor.Orphans.Enqueue(Raw.payload.root);
        Actor.TryDrain();
    }
}

public sealed class CallbackRoot : Root
{
    internal CallbackRoot(Runtime actor, KagariVal raw) : base(actor, raw) { }
    public Value Call(Value[]? args = null, CancellationToken token = default) => Actor.CallCallback(this, args, token);
}
