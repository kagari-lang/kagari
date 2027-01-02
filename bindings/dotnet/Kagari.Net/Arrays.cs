namespace Kagari;

public delegate void ReadVisitor<T>(scoped ReadOnlySpan<T> values) where T : unmanaged;
public delegate void WriteVisitor<T>(scoped Span<T> values) where T : unmanaged;

public sealed unsafe partial class Runtime
{
    private delegate void Loan(void* read, void* write, int count);

    internal void Visit<T>(Root root, ReadVisitor<T>? read, WriteVisitor<T>? write) where T : unmanaged
    {
        var kind = typeof(T) == typeof(float) ? Kind.F32 : typeof(T) == typeof(double) ? Kind.F64 :
            typeof(T) == typeof(sbyte) ? Kind.I8 : typeof(T) == typeof(short) ? Kind.I16 :
            typeof(T) == typeof(int) ? Kind.I32 : typeof(T) == typeof(long) ? Kind.I64 :
            typeof(T) == typeof(byte) ? Kind.U8 : typeof(T) == typeof(ushort) ? Kind.U16 :
            typeof(T) == typeof(uint) ? Kind.U32 : typeof(T) == typeof(ulong) ? Kind.U64 :
            throw new NotSupportedException("Numeric arrays only");
        using var turn = new Turn(this);
        Loan loan = (r, w, n) =>
        {
            if (write != null) write(new Span<T>(w, n));
            else read!(new ReadOnlySpan<T>(r, n));
        };
        var data = Handles.Allocate(loan);
        try
        {
            KagariError* e;
#if UNITY_5_3_OR_NEWER
            var visitor = (delegate* unmanaged[Cdecl]<void*, void*, void*, nuint, uint>)Marshal.GetFunctionPointerForDelegate(KeepVisitor);
#else
            delegate* unmanaged[Cdecl]<void*, void*, void*, nuint, uint> visitor = &VisitArray;
#endif
            Check(kagari_array_with_slice(turn.Ptr, root.Require(this).payload.root, (uint)kind,
                (byte)(write == null ? 0 : 1), visitor, data, &e), e);
        }
        finally { Handles.Free(data); }
    }

#if UNITY_5_3_OR_NEWER
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate uint Visitor(void* data, void* read, void* write, nuint count);
    private static readonly Visitor KeepVisitor = VisitArray;
    [AOT.MonoPInvokeCallback(typeof(Visitor))]
#else
    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
#endif
    private static uint VisitArray(void* data, void* read, void* write, nuint count)
    {
        try { Handles.Get<Loan>(data)(read, write, checked((int)count)); return 0; }
        catch { return (uint)Status.HostCallback; }
    }
}
