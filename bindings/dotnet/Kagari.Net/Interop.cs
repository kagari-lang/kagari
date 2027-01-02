global using Kagari.Native;
global using static Kagari.Native.NativeMethods;
global using static Kagari.Interop;
global using System.Runtime.CompilerServices;
global using System.Runtime.InteropServices;
global using System.Text;

namespace Kagari;

public enum Status : uint
{
    Ok = KAGARI_OK, InvalidArgument = KAGARI_ERR_INVALID_ARGUMENT, InvalidState = KAGARI_ERR_INVALID_STATE,
    Config = KAGARI_ERR_CONFIG, Compile = KAGARI_ERR_COMPILE, Verify = KAGARI_ERR_VERIFY,
    Link = KAGARI_ERR_LINK, Bind = KAGARI_ERR_BIND, ReloadConflict = KAGARI_ERR_RELOAD_CONFLICT,
    RuntimeFault = KAGARI_ERR_RUNTIME_FAULT, Cancelled = KAGARI_ERR_CANCELLED,
    HostCallback = KAGARI_ERR_HOST_CALLBACK, Unsupported = KAGARI_ERR_UNSUPPORTED, Panic = KAGARI_ERR_PANIC
}

public sealed class KagariException : Exception
{
    internal KagariException(Status status, string message, string code = "", string location = "",
        string stage = "", string trace = "") : base(message)
        => (Status, Code, Location, ConversionStage, Backtrace) = (status, code, location, stage, trace);

    public Status Status { get; }
    public string Code { get; }
    public string Location { get; }
    public string ConversionStage { get; }
    public string Backtrace { get; }
}

internal static unsafe class Interop
{
    internal static readonly UTF8Encoding Utf8 = new(false, true);

    internal static void Check(uint status, KagariError* error)
    {
        if (status == (uint)Status.Panic) Runtime.Current?.Poison();
        if (status == 0 && Runtime.Current is { Poisoned: true })
            throw new KagariException(Status.HostCallback, "Host commit failed; actor poisoned");
                if (error == null)
        {
            if (status != 0) throw new KagariException((Status)status, ((Status)status).ToString());
            return;
        }
        try
        {
            throw new KagariException((Status)kagari_error_kind(error), Text(kagari_error_message(error)),
                Text(kagari_error_code(error)), Text(kagari_error_location(error)),
                Text(kagari_error_conversion_stage(error)), Text(kagari_error_backtrace(error)));
        }
        finally { kagari_error_free(error); }
    }

    internal static string Text(KagariSlice slice) => Utf8.GetString(Bytes(slice));
    internal static ReadOnlySpan<byte> Bytes(KagariSlice slice) => new(slice.ptr, checked((int)slice.len));
    internal static byte[] Copy(KagariBytes* bytes)
    {
        try { return Bytes(kagari_bytes_slice(bytes)).ToArray(); }
        finally { kagari_bytes_free(bytes); }
    }
}

// One lexical lifetime for nested descriptor pointers and UTF-8 inputs.
internal sealed unsafe class Inputs : IDisposable
{
    private readonly List<GCHandle> pins = [];

    public T* Pin<T>(T[] items) where T : unmanaged
    {
        if (items.Length == 0) return null;
        var pin = GCHandle.Alloc(items, GCHandleType.Pinned);
        pins.Add(pin);
        return (T*)pin.AddrOfPinnedObject();
    }

    public KagariSlice Slice(byte[] data) => new() { ptr = Pin(data), len = (nuint)data.Length };
    public KagariSlice Slice(string text) => Slice(Utf8.GetBytes(text));
    public KagariSignatureDesc Describe(Signature signature) => new()
    {
        @params = (uint*)Pin(signature.Parameters.ToArray()),
        param_count = (nuint)signature.Parameters.Length,
        return_type = (uint)signature.Result
    };

    public void Dispose()
    {
        foreach (var pin in pins) pin.Free();
        pins.Clear();
    }
}

internal sealed unsafe class Owner<T> : SafeHandle where T : unmanaged
{
    internal delegate void Free(T* ptr);
    private readonly Free free;
    public override bool IsInvalid => handle == IntPtr.Zero;

    internal Owner(T* ptr, Free free) : base(IntPtr.Zero, true)
    {
        if (ptr == null) throw new KagariException(Status.InvalidState, "Native handle creation failed");
        this.free = free;
        SetHandle((nint)ptr);
    }

    protected override bool ReleaseHandle()
    {
        free((T*)handle);
        return true;
    }

    // Only single-owner builders and drafts transfer their pointer, under this lock.
    internal T* Consume()
    {
        lock (this)
        {
            if (IsClosed) throw new ObjectDisposedException(nameof(Owner<T>));
            SetHandleAsInvalid();
            return (T*)handle;
        }
    }

    internal Borrow Acquire() => new(this);

    internal readonly ref struct Borrow
    {
        private readonly Owner<T> owner;
        internal T* Ptr => (T*)owner.DangerousGetHandle();
        internal Borrow(Owner<T> owner)
        {
            this.owner = owner;
            bool success = false;
            owner.DangerousAddRef(ref success);
        }
        public void Dispose() => owner.DangerousRelease();
    }
}

// Unregister synchronously before releasing the pointer, including cancellation in flight.
internal sealed unsafe class Cancellation : IDisposable
{
    internal readonly KagariCancel* Ptr;
    private readonly CancellationTokenRegistration registration;

    internal Cancellation(CancellationToken token)
    {
        if (!token.CanBeCanceled) return;
        Ptr = kagari_cancel_new();
        if (Ptr == null) throw new OutOfMemoryException();
        registration = token.Register(static state => kagari_cancel_trigger(((Cancellation)state!).Ptr), this);
    }

    public void Dispose()
    {
        registration.Dispose();
        if (Ptr != null) kagari_cancel_free(Ptr);
    }
}

internal static unsafe class Handles
{
    private static int count;
    internal static int Count => Volatile.Read(ref count);
    internal static void* Allocate(object? value)
    {
        if (value == null) return null;
        var handle = GCHandle.Alloc(value);
        Interlocked.Increment(ref count);
        return (void*)GCHandle.ToIntPtr(handle);
    }

    internal static T Get<T>(void* data) => (T)GCHandle.FromIntPtr((nint)data).Target!;
    internal static void Free(void* data)
    {
        if (data == null) return;
        GCHandle.FromIntPtr((nint)data).Free();
        Interlocked.Decrement(ref count);
    }

    internal static void Transfer(void* data, uint status, KagariError* error)
    {
        if (status != 0) Free(data);
        Check(status, error);
    }

#if UNITY_5_3_OR_NEWER
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    internal delegate void DropDelegate(void* data);
    private static readonly DropDelegate KeepDrop = Drop;
    internal static delegate* unmanaged[Cdecl]<void*, void> Release => (delegate* unmanaged[Cdecl]<void*, void>)Marshal.GetFunctionPointerForDelegate(KeepDrop);
    [AOT.MonoPInvokeCallback(typeof(DropDelegate))]
#else
    internal static delegate* unmanaged[Cdecl]<void*, void> Release => &Drop;
    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
#endif
    private static void Drop(void* data)
    {
        try { Free(data); } catch { /* A native destructor has no error channel. */ }
    }
}
