using Kagari.Native;
using static Kagari.Native.NativeMethods;

namespace Kagari.Tests;

public sealed unsafe class RawAbi
{
    private static void Rejected(uint code, KagariError* error, Status expected)
    {
        try
        {
            Assert.Equal((uint)expected, code);
            Assert.True(error != null);
            Assert.Equal(code, kagari_error_kind(error));
            Assert.True(kagari_error_message(error).len > 0);
        }
        finally { kagari_error_free(error); }
    }

    [Fact]
    public void InvalidInputsClearOutputsAndDoNotConsumeLeases()
    {
        using var args = new Inputs();
        KagariEngine* engine;
        KagariError* error;
        Interop.Check(kagari_engine_build(kagari_engine_builder_new(), &engine, &error), error);
        using var engineOwner = new Owner<KagariEngine>(engine, kagari_engine_free);
        using var engineBorrow = engineOwner.Acquire();
        KagariSharedProgram* program;
        Interop.Check(kagari_engine_load_bytes(engineBorrow.Ptr, args.Slice(Artifact("values.kbc")), null, &program, &error), error);
        using var programOwner = new Owner<KagariSharedProgram>(program, kagari_program_free);
        using var programBorrow = programOwner.Acquire();
        using var runtime = new Owner<KagariRuntime>(kagari_program_create_runtime(programBorrow.Ptr, null, 0, null, null), kagari_runtime_free);
        using var turn = runtime.Acquire();
        var rt = turn.Ptr;
        KagariRoot empty;
        Interop.Check(kagari_string_new(rt, default, &empty, &error), error);
        KagariRoot invalid = empty;
        Rejected(kagari_string_new(rt, new() { len = 1 }, &invalid, &error), error, Status.InvalidArgument);
        Assert.Equal(0UL, invalid.actor_id);
        Assert.Equal(0u, kagari_root_drop(rt, empty));
        Assert.Equal((uint)Status.InvalidState, kagari_root_drop(rt, empty));
        KagariRoot fresh;
        Interop.Check(kagari_string_new(rt, default, &fresh, &error), error);
        Assert.Equal(empty.slot, fresh.slot);
        Assert.NotEqual(empty.generation, fresh.generation);
        Rejected(kagari_root_clone(rt, empty, &invalid, &error), error, Status.InvalidState);
        Assert.Equal(0u, kagari_root_drop(rt, fresh));
        (string name, uint tag, ulong bits)[] malformed =
        [
            ("i32", uint.MaxValue, 0), ("bool", KAGARI_VAL_BOOL, 2),
            ("char", KAGARI_VAL_CHAR, 0xd800), ("char", KAGARI_VAL_CHAR, 0x110000),
            ("i8", KAGARI_VAL_I8, 128), ("i16", KAGARI_VAL_I16, 32768), ("i32", KAGARI_VAL_I32, 1UL << 31),
            ("u8", KAGARI_VAL_U8, 256), ("u16", KAGARI_VAL_U16, 65536), ("u32", KAGARI_VAL_U32, 1UL << 32)
        ];
        foreach (var (name, tag, bits) in malformed)
        {
            KagariFunc* fn;
            Interop.Check(kagari_program_bind_func(programBorrow.Ptr, args.Slice("echo_" + name), 0, null, &fn, &error), error);
            try
            {
                KagariVal arg = new() { tag = tag, payload = new() { u64 = bits } };
                KagariVal result = arg;
                Rejected(kagari_runtime_call(rt, fn, &arg, 1, null, &result, &error), error, Status.InvalidArgument);
                Assert.Equal(0u, result.tag);
                Assert.Equal(0UL, result.payload.u64);
            }
            finally { kagari_func_free(fn); }
        }
    }
}
