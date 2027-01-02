// The Unity .NET Standard profile does not include Rune or IsExternalInit.
namespace System.Runtime.CompilerServices
{
    internal static class IsExternalInit { }
}

namespace Kagari
{
    public readonly record struct UnicodeScalar
    {
        public int Value { get; }
        public UnicodeScalar(int value)
        {
            if ((uint)value > 0x10ffff || value is >= 0xd800 and <= 0xdfff)
                throw new ArgumentOutOfRangeException(nameof(value));
            Value = value;
        }
    }
}
