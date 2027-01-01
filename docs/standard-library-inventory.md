# Standard library API inventory

This catalog records shipped signatures and design proposals. The
[roadmap](implementation-roadmap.md#implementation-order) owns the delivery
order and the [Std plan](plans/stdlib.md#application-standard-library)
owns architecture, migration and acceptance. Current behavior belongs to
the [specifications](README.md#language-and-execution-specifications).

## Application API index

**Application foundations are implemented.** Later chapters describe proposed
public contracts, including changes to existing signatures. The numbered sections label shipped
and proposed operations separately. A draft name neither registers a
provider nor changes the prelude. See the [feature table](plans/stdlib.md#build-selections)
for proposed Cargo selections and the [release build](plans/stdlib.md#migration-and-official-binary)
for the ready-to-use CLI.

| I want to… | API design | Shipped starting point |
| --- | --- | --- |
| Write business rules and explain failures | [Collection results](spec/collection-access.md#shared-interface-surface), [assertions](spec/failure-semantics.md#explicit-script-failures), [formatting](spec/syntax.md#interpolated-strings), [logs](spec/builtins.md#structured-logs) | [Carriers](#2-option-result-and-controlflow), [collection interfaces](#5-collection-interfaces) |
| Read files and build CLI tools | [Paths](plans/stdlib/io.md#paths), [streams](plans/stdlib/io.md#byte-streams-and-terminals), [mounted files](plans/stdlib/io.md#mounted-files), [environment and processes](plans/stdlib/io.md#tools-and-later-adapters) | [Text output](#14-host-services-and-tooling) |
| Schedule a daily job | [Clocks](plans/stdlib/time.md#durations-and-clocks), [calendar](plans/stdlib/time.md#calendar-and-zones), [timers and fan-in](plans/stdlib/time.md#timers-and-composition) | [Task and Future](#existing-task-foundation) |
| Import and validate data | [Shared conversion](plans/stdlib/data.md#shared-conversion-model), [JSON, CSV, TOML and INI](plans/stdlib/data.md#text-formats), [binary, Base64, hex and regex](plans/stdlib/data.md#bytes-codecs-and-matching) | [JSON](spec/json.md), [text and bytes](#4-strings-characters-and-bytes) |
| Call an API and store results | [URL and UUID](plans/stdlib/services.md#url-and-identifiers), [HTTP](plans/stdlib/services.md#http-client), [SQL and SQLite](plans/stdlib/services.md#sql-and-sqlite) | [Typed providers](spec/embedding-api.md#registering-asynchronous-native-functions) |
| Serve requests and stream data | [Networks and drivers](plans/stdlib/services.md#networks-and-drivers), [channels and streams](plans/stdlib/time.md#channels-and-asynchronous-streams) | [Structured waits](spec/execution.md#structured-two-input-composition) |
| Export or reuse a package | [Utilities](plans/stdlib/packages.md#utilities), [official packages](plans/stdlib/packages.md#official-packages) | [Package contract](spec/packages.md) |

The chapters use the notation below. An operation written as `Type.method`
takes that receiver. `Type::method` is static. Tables group related names
and omit repeated types. Name choices, package splits and signatures are
review targets. Current users should rely on the linked shipped contracts.

## How to read the signatures

- **Implemented**: present in current declarations, or explicitly identified below
  as a language/host facility. It does not mean a new test matrix was run.
- **Draft — gap**: proposed completion of an existing family; not callable today.
- **Draft — requested**: the requested Index/BTree products; signatures and semantics
  still need approval.
- **Draft — candidate**: optional product to evaluate, not mandatory foundation.
- **Host-provided**: requires an explicitly installed service, not ambient authority.
- **Deferred**: scope recorded without inventing a settled API.

Signature blocks use **normalized interface notation**, not compilable Kagari source.
`Type<T> { ... }` groups methods by owner; `trait` lists interface requirements;
`self` is the receiver, and its absence denotes a static operation. Parameter names
are descriptive, not necessarily the registration's generated names. `where` states
bounds; associated-type equalities describe checked capabilities. `fn(A) -> B` is
callback notation. No Rust references, borrowing, moves or trait-object restrictions
are implied. Heading groups are topics, not newly approved module paths.

Lengths, indices and capacities use `u64`, not host `usize`. Returned objects may
share identity; copying a container does not deep-copy its elements. A displayed
method on a trait is available through that capability; concrete return-type
exceptions are shown separately. Proposed cursor/error types are explicitly named
sketches, not existing declarations.

### Contents

1. [Protocols and conversions](#1-protocols-and-conversions)
2. [Option, Result and ControlFlow](#2-option-result-and-controlflow)
3. [Numbers and booleans](#3-numbers-and-booleans)
4. [Strings, characters and bytes](#4-strings-characters-and-bytes)
5. [Collection interfaces](#5-collection-interfaces)
6. [Array, Vec, HashMap and HashSet](#6-array-vec-hashmap-and-hashset)
7. [IndexMap and IndexSet](#7-indexmap-and-indexset)
8. [BTreeMap and BTreeSet](#8-btreemap-and-btreeset)
9. [VecDeque and other collections](#9-vecdeque-and-other-collections)
10. [Iteration, algorithms and grouping](#10-iteration-algorithms-and-grouping)
11. [Ranges](#11-ranges)
12. [Async, time and randomness](#12-async-time-and-randomness)
13. [Formats and optional packages](#13-formats-and-optional-packages)
14. [Host services and tooling](#14-host-services-and-tooling)
15. [Implementation boundaries](#15-implementation-boundaries)

### Authority and installation

The defining sources are the [packaged core and alloc modules](../library/core/)
and the [authored standard declarations](../library/std/),
including the [official prelude](../library/std/std/prelude.kgr).
[Standard declarations](spec/standard-declarations.md),
[builtins](spec/builtins.md), [collection access](spec/collection-access.md) and
[value semantics](spec/value-semantics.md) own their detailed contracts. An internal
Rust container or an old prospective name is not evidence of an installed API.

`SourceSession::core` selects Core and Alloc without the Std prelude.
`SourceSession::standard` adds Std, including six collection interfaces, four
Script containers, identity-preserving facades and the prelude. Source checking
is independent of [Runtime provider installation](native-registration.md).
The editor instead reads the [published declarations](spec/packages.md#editor-declaration-exports)
without those bindings. Source-free execution uses verified programs and any
demanded bindings, not the `.kgr` files or a global stdlib catalog. Additional pure
modules may be optional. Clocks, entropy,
logging, IO and application services require host providers. New products do not
automatically enter the prelude. These names do not imply Rust no_std semantics.

## 1. Protocols and conversions

**Implemented in core** — see [comparison](../library/core/core/cmp.kgr),
[conversion](../library/core/core/convert.kgr) and [operators](../library/core/core/ops.kgr).

```text
trait PartialEq {
    eq(self, other: Self) -> bool
}
trait Eq: PartialEq {}
trait PartialOrd: PartialEq {
    partial_cmp(self, other: Self) -> Option<Ordering>
}
trait Ord: Eq + PartialOrd {
    cmp(self, other: Self) -> Ordering
}
Ordering = Less | Equal | Greater

trait Hash { hash(self) -> i64 }
trait Debug { debug(self) -> String }
trait Display { display(self) -> String }
trait Default { default() -> Self }

trait From<S> { from(value: S) -> Self }
trait Into<T> { into(self) -> T }
trait TryFrom<S> {
    type Error
    try_from(value: S) -> Result<Self, Self::Error>
}
trait TryInto<T> {
    type Error
    try_into(self) -> Result<T, Self::Error>
}
trait FromStr {
    type Err
    from_str(text: String) -> Result<Self, Self::Err>
}
```

Core supplies conditional Script impls of `Into` for `From` and `TryInto` for
`TryFrom`. The reverse methods call the selected forward implementation. Use `!`
for the error type when a conversion cannot return an error. Implementations are
type-specific: the existence of `Default` or `FromStr` does not give every type
that capability.

**Implemented** — operator, call and indexed read protocols. Each trait in
this block declares `type Output`:

```text
Add<Rhs>      add(self, rhs: Rhs) -> Self::Output
Sub<Rhs>      sub(self, rhs: Rhs) -> Self::Output
Mul<Rhs>      mul(self, rhs: Rhs) -> Self::Output
Div<Rhs>      div(self, rhs: Rhs) -> Self::Output
Rem<Rhs>      rem(self, rhs: Rhs) -> Self::Output
BitAnd<Rhs>   bitand(self, rhs: Rhs) -> Self::Output
BitOr<Rhs>    bitor(self, rhs: Rhs) -> Self::Output
BitXor<Rhs>   bitxor(self, rhs: Rhs) -> Self::Output
Shl<Rhs>      shl(self, rhs: Rhs) -> Self::Output
Shr<Rhs>      shr(self, rhs: Rhs) -> Self::Output
Neg           neg(self) -> Self::Output
Not           not(self) -> Self::Output
Index<Key>    index(self, key: Key) -> Self::Output
Fn<Args>      call(self, args: Args) -> Self::Output
```

`Args` is a tuple. Identity operators remain distinct from value equality. User
structs/enums do not receive an implicit identity-based Eq/Hash implementation.

**Implemented** — [indexed replacement](spec/builtins.md#indexing-protocols).
`core::ops::IndexSet`, re-exported by `std::ops`, binds the read output rather
than declaring another associated type:

```text
trait IndexSet<Key, Value>: Index<Key, Output = Value> {
    index_set(self, key: Key, value: Value) -> ()
}
```

**Draft — gap** — comparison conveniences:

```text
Ordering {
    is_eq(self) -> bool
    is_lt(self) -> bool
    is_gt(self) -> bool
    reverse(self) -> Ordering
    then(self, other: Ordering) -> Ordering
    then_with(self, next: fn() -> Ordering) -> Ordering
}
min<T: Ord>(left: T, right: T) -> T
max<T: Ord>(left: T, right: T) -> T
clamp<T: Ord>(value: T, min: T, max: T) -> T
```

`then_with` would invoke its callback only for Equal. Invalid clamp bounds require
an explicit failure rule. **Deferred:** derive authoring, universal clone/deep-copy,
and native associated constants/const evaluation. Do not add protocols merely to
match Rust's trait count or simulate constants through compiler-recognized names.

## 2. Option, Result and ControlFlow

**Implemented in core** — [Option](../library/core/core/option.kgr),
[Result](../library/core/core/result.kgr) and [propagation protocols](../library/core/core/ops.kgr):

```text
Option<T> = Some(T) | None
Result<T, E> = Ok(T) | Err(E)
ControlFlow<B, C> = Break(B) | Continue(C)

Option<T> { default() -> Option<T> }

trait FromResidual<R> {
    from_residual(residual: R) -> Self
}
trait Try: FromResidual<Self::Residual> {
    type Output
    type Residual
    from_output(output: Self::Output) -> Self
    branch(self) -> ControlFlow<Self::Residual, Self::Output>
}
```

Option defaults to None without `T: Default`. Result has no general default.
`Ok` and `Err` are ordinary variants. For `Err(e)`, `?` uses
`Try::branch` and `FromResidual::from_residual` to convert `e` through `From`
once. Neither construction nor propagation captures a stack.
[Explicit backtrace capture](architecture/runtime.md#constructor-diagnostics)
is a Rust `NativeCtx` operation, not a script method. The combinators below use
ordinary Script bodies and require no optional Std installation.

Extraction on a wrong variant follows the [explicit failure contract](spec/failure-semantics.md#explicit-script-failures).

**Implemented** — Option conveniences:

```text
Option<T> {
    unwrap(self) -> T
    expect(self, message: String) -> T
    is_some(self) -> bool
    is_none(self) -> bool
    is_some_and(self, predicate: fn(T) -> bool) -> bool
    map<U>(self, transform: fn(T) -> U) -> Option<U>
    map_or<U>(self, default: U, map: fn(T) -> U) -> U
    map_or_else<U>(self, fallback: fn() -> U, map: fn(T) -> U) -> U
    and_then<U>(self, transform: fn(T) -> Option<U>) -> Option<U>
    filter(self, predicate: fn(T) -> bool) -> Option<T>
    or_else(self, fallback: fn() -> Option<T>) -> Option<T>
    unwrap_or(self, fallback: T) -> T
    unwrap_or_else(self, fallback: fn() -> T) -> T
    unwrap_or_default(self) -> T where T: Default
    ok_or<E>(self, error: E) -> Result<T, E>
    ok_or_else<E>(self, error: fn() -> E) -> Result<T, E>
}
Option<Option<T>> { flatten(self) -> Option<T> }
Option<Result<T, E>> { transpose(self) -> Result<Option<T>, E> }
```

**Implemented** — Result and ControlFlow conveniences:

```text
Result<T, E> {
    unwrap(self) -> T
    expect(self, message: String) -> T
    unwrap_err(self) -> E
    expect_err(self, message: String) -> E
    is_ok(self) -> bool
    is_err(self) -> bool
    is_ok_and(self, predicate: fn(T) -> bool) -> bool
    is_err_and(self, predicate: fn(E) -> bool) -> bool
    map<U>(self, transform: fn(T) -> U) -> Result<U, E>
    map_or<U>(self, default: U, map: fn(T) -> U) -> U
    map_or_else<U>(self, fallback: fn(E) -> U, map: fn(T) -> U) -> U
    map_err<F>(self, transform: fn(E) -> F) -> Result<T, F>
    and_then<U>(self, transform: fn(T) -> Result<U, E>) -> Result<U, E>
    or_else<F>(self, recover: fn(E) -> Result<T, F>) -> Result<T, F>
    unwrap_or(self, fallback: T) -> T
    unwrap_or_else(self, fallback: fn(E) -> T) -> T
    unwrap_or_default(self) -> T where T: Default
    ok(self) -> Option<T>
    err(self) -> Option<E>
}
Result<Result<T, E>, E> { flatten(self) -> Result<T, E> }
Result<Option<T>, E> { transpose(self) -> Option<Result<T, E>> }

ControlFlow<B, C> {
    is_break(self) -> bool
    is_continue(self) -> bool
    break_value(self) -> Option<B>
    continue_value(self) -> Option<C>
    map_break<D>(self, transform: fn(B) -> D) -> ControlFlow<D, C>
    map_continue<D>(self, transform: fn(C) -> D) -> ControlFlow<B, D>
}
```

Fallback values are eager arguments; fallback callbacks are lazy. Callbacks run
only for the [selected branch](spec/builtins.md#branch-selection-and-conversion), once.
A standard Error display/source-chain protocol remains a separate design choice.

## 3. Numbers and booleans

See the [numeric API contract](spec/builtins.md#numeric-scalar-methods) for the split
between `core::num` and optional `std::math::FloatMath`.
`I` below means each concrete integer type: i8/i16/i32/i64/u8/u16/u32/u64.
`F` means f32 or f64. These are catalog abbreviations, **not numeric traits**.

**Implemented** — in addition to checked language arithmetic:

```text
I {
    min(self, other: I) -> I
    max(self, other: I) -> I
    clamp(self, min: I, max: I) -> I
    wrapping_add(self, rhs: I) -> I
    wrapping_sub(self, rhs: I) -> I
    wrapping_mul(self, rhs: I) -> I
    checked_add(self, rhs: I) -> Option<I>
    checked_sub(self, rhs: I) -> Option<I>
    checked_mul(self, rhs: I) -> Option<I>
    checked_div(self, rhs: I) -> Option<I>
    checked_rem(self, rhs: I) -> Option<I>
    overflowing_add(self, rhs: I) -> (I, bool)
    overflowing_sub(self, rhs: I) -> (I, bool)
    overflowing_mul(self, rhs: I) -> (I, bool)
    saturating_add(self, rhs: I) -> I
    saturating_sub(self, rhs: I) -> I
    saturating_mul(self, rhs: I) -> I
    checked_pow(self, exponent: u32) -> Option<I>
    wrapping_pow(self, exponent: u32) -> I
    saturating_pow(self, exponent: u32) -> I
    rotate_left(self, count: u32) -> I
    rotate_right(self, count: u32) -> I
    count_ones(self) -> u32
    leading_zeros(self) -> u32
    trailing_zeros(self) -> u32
}
S {
    abs(self) -> S
    checked_abs(self) -> Option<S>
}
U { wrapping_add_signed(self, rhs: S) -> U }
```

Here U/S are corresponding unsigned/signed widths, for example u32/i32.

```text
F {
    abs(self) -> F
    sqrt(self) -> F
    floor(self) -> F
    ceil(self) -> F
    round(self) -> F
    trunc(self) -> F
    fract(self) -> F
    min(self, other: F) -> F
    max(self, other: F) -> F
    clamp(self, min: F, max: F) -> F
    is_nan(self) -> bool
    is_infinite(self) -> bool
    is_finite(self) -> bool
}
f32 { to_bits(self) -> u32; from_bits(bits: u32) -> f32 }
f64 { to_bits(self) -> u64; from_bits(bits: u64) -> f64 }
```

Optional `std::math::FloatMath` for each `F` (std prelude or explicit import):

```text
FloatMath for F {
    sin(self) -> F
    cos(self) -> F
    tan(self) -> F
    asin(self) -> F
    acos(self) -> F
    atan(self) -> F
    atan2(self, other: F) -> F
    exp(self) -> F
    ln(self) -> F
    powf(self, exponent: F) -> F
    powi(self, exponent: i32) -> F
    log2(self) -> F
    log10(self) -> F
    log(self, base: F) -> F
    exp2(self) -> F
    exp_m1(self) -> F
    ln_1p(self) -> F
    cbrt(self) -> F
    hypot(self, other: F) -> F
    sinh(self) -> F
    cosh(self) -> F
    tanh(self) -> F
    asinh(self) -> F
    acosh(self) -> F
    atanh(self) -> F
    signum(self) -> F
    to_radians(self) -> F
    to_degrees(self) -> F
    lerp(self, target: F, t: F) -> F
    inv_lerp(self, target: F, value: F) -> F
    remap(self, from: F, to: F, out_min: F, out_max: F) -> F
    smoothstep(self, low: F, high: F) -> F
    move_towards(self, target: F, max_delta: F) -> F
    approx_eq(self, other: F, abs: F, rel: F) -> bool
}
std::math {
    gcd(left: i64, right: i64) -> u64
    lcm(left: i64, right: i64) -> u64
}
```

`approx_eq` uses the [tolerance rules](spec/failure-semantics.md#explicit-script-failures)
of `core::panic::assert_approx_eq(left: f64, right: f64, abs: f64, rel: f64)`
at the receiver's width.

The width-specific `std::math::f32` and `std::math::f64` modules supply `PI`,
`TAU`, `E`, `FRAC_PI_2`, `FRAC_PI_4`, `SQRT_2`, `LN_2` and `LN_10`.

Numeric types and bool implement FromStr with ParseError; parsing does not
implicitly trim. Potentially failing integer conversions use TryFromIntError;
lossless `TryFrom` conversions use `!`. Floats retain IEEE-style PartialEq
and do not automatically implement Eq/Hash.

**Draft — gap** — integer utility surface, expanded per applicable concrete type:

```text
I {
    checked_div_euclid(self, rhs: I) -> Option<I>
    checked_rem_euclid(self, rhs: I) -> Option<I>
    checked_ilog(self, base: I) -> Option<u32>
    count_zeros(self) -> u32
    swap_bytes(self) -> I
    to_le_bytes(self) -> [u8]
    to_be_bytes(self) -> [u8]
    from_le_bytes(bytes: [u8]) -> Result<I, ByteLengthError>
    from_be_bytes(bytes: [u8]) -> Result<I, ByteLengthError>
    from_str_radix(text: String, radix: u32) -> Result<I, ParseError>
    to_str_radix(self, radix: u32) -> String
}
S {
    signum(self) -> S
    is_positive(self) -> bool
    is_negative(self) -> bool
}
```

S denotes signed integers. ByteLengthError is a proposed error; `[u8]` does not
encode the width in its type. Radix ranges and invalid formatting radix behavior
must be specified. ParseError::InvalidRadix is not evidence of a current parser.

**Draft — gap/candidate** — floating and boolean utilities:

```text
F {
    total_cmp(self, other: F) -> Ordering
    is_sign_positive(self) -> bool
    is_sign_negative(self) -> bool
    is_normal(self) -> bool
    is_subnormal(self) -> bool
    mul_add(self, multiplier: F, addend: F) -> F
}
bool {
    then<T>(self, make: fn() -> T) -> Option<T>
    then_some<T>(self, value: T) -> Option<T>
}
```

Total comparison would not change float equality/hash contracts. Precision,
NaN/signed-zero and overflow policies remain explicit. Decimal, big integer and
rational types are optional candidates, not automatic arithmetic promotion.

## 4. Strings, characters and bytes

**Implemented** — [`alloc::string`](../library/core/alloc/string.kgr) owns
immutable UTF-8 `String`, `Utf8Error`, `StringBuilder` and six lazy cursor types.
See [text operations](spec/builtins.md#primitive-operations-and-formatting) and
[explicit traversal](spec/builtins.md#explicit-string-traversal) for search,
checked slicing, UTF-8 conversion, case mapping and splitting.
Length/search/slice offsets are in bytes; `char_count` counts Unicode scalars.
String itself has neither implicit `Iterable` nor indexing.

[Character contracts](spec/builtins.md#character-scalar) in `core::char`:
Unicode scalar comparison/hash/default; `From<char>` for u32 and String;
`TryFrom<u32>` for char with CharTryFromError. Display/Debug and identifier
interpolation already provide basic formatting.

**Implemented** — string concatenation through the ordinary Add protocol:

```text
impl Add<String> for String {
    type Output = String
    add(self, rhs: String) -> String
}

"AAA" + "BBB" -> "AAABBB"
```

Concatenation returns a new immutable String without modifying either operand.
Both operands must be String; this does not introduce implicit formatting of other
values. Preserve left-to-right, once-only operand evaluation. The implementation
should construct the result in O(left.len() + right.len()) time and output space,
with checked combined length and ordinary allocation-failure handling. Repeated
concatenation in a loop can still copy a growing prefix on each iteration; this
is not a substitute for `StringBuilder`. No special compiler operator
or GC container mechanism is required beyond the selected Add implementation.

**Implemented** — parsing, text and character operations:

```text
String {
    parse<T: FromStr>(self) -> Result<T, T::Err>
    to_utf8(self) -> [u8]
    eq_ignore_ascii_case(self, other: String) -> bool
    splitn(self, limit: u64, sep: String) -> Split
}
char {
    is_ascii(self) -> bool
    is_ascii_digit(self) -> bool
    is_ascii_alphabetic(self) -> bool
    is_ascii_alphanumeric(self) -> bool
    is_ascii_hexdigit(self) -> bool
    is_ascii_lowercase(self) -> bool
    is_ascii_uppercase(self) -> bool
    is_ascii_whitespace(self) -> bool
    is_alphabetic(self) -> bool
    is_alphanumeric(self) -> bool
    is_numeric(self) -> bool
    is_whitespace(self) -> bool
    is_control(self) -> bool
    is_lowercase(self) -> bool
    is_uppercase(self) -> bool
    to_digit(self, radix: u32) -> Option<u32>
    from_digit(digit: u32, radix: u32) -> Option<char>
    len_utf8(self) -> u64
    len_utf16(self) -> u64
    to_lowercase(self) -> String
    to_uppercase(self) -> String
}
```

Unicode case mapping can expand into several scalars, hence String results
for character mappings. Invalid digits and radices return None.

**Draft — gap** — `String::from_utf8_lossy<I: Iterable<Item = u8>>(bytes: I) -> String`.
Beyond [static format suffixes](spec/syntax.md#interpolated-strings),
dynamic formatting and a writer abstraction need separate selection. `[u8]` and
compact `Vec<u8>` already provide byte storage; `String::bytes()` exposes a
cursor, not a byte container. Checked byte readers, endian access and codecs
may build on the existing containers. **Deferred:** zero-copy shared views,
normalization, graphemes, locale/collation and regex. Byte, scalar and grapheme
units must never be interchanged implicitly.

## 5. Collection interfaces

**Implemented** — [authored collection interfaces](../library/std/std/collections.kgr).
These are shared capabilities, not storage layouts. Readonly interfaces are live,
shallow views and do not prohibit mutation through another alias.

```text
trait List<T>: Index<u64, Output = T> {
    dyn_iter(self) -> Iterator<Item = T>
    len(self) -> u64
    is_empty(self) -> bool
    get(self, index: u64) -> Option<T>
}
trait MutableList<T>: List<T> + IndexSet<u64, T> {
    push(self, value: T) -> ()
    pop(self) -> Option<T>
    insert(self, index: u64, value: T) -> ()
    remove(self, index: u64) -> Option<T>
    clear(self) -> ()
    set(self, index: u64, value: T) -> ()
    sort_by(self, compare: fn(T, T) -> Ordering) -> ()
}
trait Map<K, V>: Index<K, Output = V> {
    dyn_iter(self) -> Iterator<Item = (K, V)>
    len(self) -> u64
    is_empty(self) -> bool
    contains_key(self, key: K) -> bool
    get(self, key: K) -> Option<V>
}
trait MutableMap<K, V>: Map<K, V> + IndexSet<K, V> {
    insert(self, key: K, value: V) -> Option<V>
    remove(self, key: K) -> Option<V>
    clear(self) -> ()
}
trait Set<T> {
    dyn_iter(self) -> Iterator<Item = T>
    len(self) -> u64
    is_empty(self) -> bool
    contains(self, value: T) -> bool
}
trait MutableSet<T>: Set<T> {
    insert(self, value: T) -> bool
    remove(self, value: T) -> bool
    clear(self) -> ()
}
```

`List` and `Map` expose indexed reads only. `MutableList` and `MutableMap`
inherit indexed replacement. The named `set` method remains a separate list
API; it does not enable subscript assignment by itself.

Each of these six applied interfaces implements `Iterable` through
`dyn_iter`. Concrete collections implement `Iterable` with their own
cursor. A generic requiring both capabilities declares both bounds.
Map/Set interfaces do **not** require Hash or Ord; concrete storage selects its
membership requirements. [Mutation results](spec/collection-access.md#shared-interface-surface)
agree across concrete types and their mutable interfaces.

Searches on `Vec` and projections, stored-key lookup and guarded updates on
`HashMap` are [concrete methods](spec/collection-access.md#concrete-std-surface),
not requirements of `List`, `Map` or their mutable counterparts.

**Draft — gap** — shared conveniences; final default-method versus extension
ownership is not selected:

```text
List<T> {
    first(self) -> Option<T>
    last(self) -> Option<T>
    chunks(self, size: u64) -> Iterator<List<T>>
    windows(self, size: u64) -> Iterator<List<T>>
}
MutableMap<K, V> {
    retain(self, keep: fn(K, V) -> bool) -> ()
    extend<I: Iterable<Item = (K, V)>>(self, source: I) -> ()
}
Set<T> {
    is_subset(self, other: Set<T>) -> bool
    is_superset(self, other: Set<T>) -> bool
    is_disjoint(self, other: Set<T>) -> bool
    union(self, other: Set<T>) -> Iterator<T>
    intersection(self, other: Set<T>) -> Iterator<T>
    difference(self, other: Set<T>) -> Iterator<T>
    symmetric_difference(self, other: Set<T>) -> Iterator<T>
}
```

In **draft blocks only**, `Iterator<T>` abbreviates a result implementing
`Iterator<Item = T>`; it is not a new generic form of the installed Iterator trait.
The eventual declaration may name a concrete adapter or a checked interface.

Draft chunks/windows copy each emitted container structure, sharing elements;
zero size would be rejected. This is not a zero-copy view or a promise of O(1)
work per copied window.

Draft set algebra is lazy, using the participating sets' membership semantics;
union emits the left traversal then right-only items, intersection/difference use
left order, symmetric difference emits left-only then right-only. Unspecified
source order stays unspecified. Agreement of membership semantics, mutation
invalidation and resulting complexity need approval. Do not add an unnecessary
Hash bound to generic Set.

## 6. Array, Vec, HashMap and HashSet

### Array: fixed length

Fixed-length array operations in [`core::array`](spec/builtins.md#namespaces-and-prelude):

```text
array::from_fn<T>(count: u64, make: fn(u64) -> T) -> [T]

[T] {
    len(self) -> u64
    is_empty(self) -> bool
    fill(self, value: T)
    copy(self) -> [T]
    copy_from(self, source: [T])
    copy_within(self, source: u64, target: u64, count: u64)
    index(self, key: u64) -> T
    index_set(self, key: u64, value: T) -> ()
    eq(self, other: [T]) -> bool where T: PartialEq
}
```

Repetition shares a value. `from_fn` computes each element in order.
[Bulk copies](spec/value-semantics.md#repeat-arrays-and-bulk-replacement) are shallow.
Builtin `u64` assignment takes priority. The Script `IndexSet<u64, T>` method
uses that direct store. [Custom keys](spec/collection-access.md#shared-interface-surface)
use the matching protocols.
Core supplies array `Iterable`; arrays are not `List`/`MutableList`. They have
no installed `new`/`from`/`default`/`from_iter`/`get`/`set` methods or `Eq`/`Hash`.

### Vec: growable sequence and stack

**Implemented** in [Vec](../library/std/std/collections/sequence/vec.kgr):
implements `MutableList`, `Iterable` and the concrete Vec algorithms in section 10.

```text
Vec<T> {
    default() -> Vec<T>
    with_capacity(capacity: u64) -> Vec<T>
    capacity(self) -> u64
    from_fn(length: u64, make: fn(u64) -> T) -> Vec<T>
    truncate(self, length: u64) -> ()
    first(self) -> Option<T>
    last(self) -> Option<T>
    new() -> Vec<T>
    from(array: [T]) -> Vec<T>
    to_array(self) -> [T]
    from_iter<I: Iterable<Item = T>>(source: I) -> Vec<T>
    iter(self) -> VecIter<T>
    contains(self, value: T) -> bool where T: PartialEq
    binary_search(self, value: T) -> Result<u64, u64> where T: Ord
    binary_search_by(self, compare: fn(T) -> Ordering) -> Result<u64, u64>
    binary_search_by_key<K: Ord>(self, key: K, project: fn(T) -> K)
        -> Result<u64, u64>
    partition_point(self, predicate: fn(T) -> bool) -> u64
    reserve(self, additional: u64) -> ()
    reserve_exact(self, additional: u64) -> ()

    push(self, value: T) -> ()
    extend<I: Iterable<Item = T>>(self, source: I) -> ()
    insert(self, index: u64, value: T) -> ()
    set(self, index: u64, value: T) -> ()
    swap(self, left: u64, right: u64) -> ()
    swap_remove(self, index: u64) -> T
    reverse(self) -> ()
    clear(self) -> ()
}
```

`from(array)` is inherent, not an implementation of `From<[T]>`. Vec implements
`Default` and conditional `Eq`. Concrete and interface `push` and `insert` return
unit. Unlike `remove` in section 5, `swap_remove` traps on an invalid index.
See the [concrete collection contract](spec/collection-access.md#concrete-std-surface)
for search preconditions, insertion positions and cursor invalidation on `extend`.

**Draft — gap**:

```text
Vec<T> {
    try_reserve(self, additional: u64) -> Result<(), ReserveError>
    shrink_to_fit(self) -> ()
    shrink_to(self, minimum_capacity: u64) -> ()
    resize(self, len: u64, value: T) -> ()
    resize_with(self, len: u64, make: fn() -> T) -> ()
    append(self, source: Vec<T>) -> ()
    split_off(self, at: u64) -> Vec<T>
}
```

ReserveError is proposed. Draft append moves source elements and empties the
source; self-append needs an explicit alias rule. Resize with one object shares
that object; resize_with invokes a generator for each new element.

### HashMap and HashSet: unordered membership

**Implemented** in [HashMap](../library/std/std/collections/hash/map.kgr) and
[HashSet](../library/std/std/collections/hash/set.kgr) over a
[shared table](../library/std/std/collections/hash.kgr).
Other methods include the shared read, membership, removal and iteration surface:

```text
HashMap<K: Eq + Hash, V> {
    default() -> HashMap<K, V>
    with_capacity(capacity: u64) -> HashMap<K, V>
    capacity(self) -> u64
    reserve(self, additional: u64) -> ()
    new() -> HashMap<K, V>
    from_entries(entries: [(K, V)]) -> HashMap<K, V>
    to_entries(self) -> [(K, V)]
    from_iter<I: Iterable<Item = (K, V)>>(source: I) -> HashMap<K, V>
    insert(self, key: K, value: V) -> Option<V>
    clear(self) -> ()
    iter(self) -> HashMapIter<K, V>
    keys(self) -> MapIterator<HashMapIter<K, V>, K>
    values(self) -> MapIterator<HashMapIter<K, V>, V>
    get_key_value(self, key: K) -> Option<(K, V)>
    get_or_insert_with(self, key: K, make: fn() -> V) -> V
    update(self, key: K, change: fn(Option<V>) -> V) -> V
}
HashSet<T: Eq + Hash> {
    default() -> HashSet<T>
    with_capacity(capacity: u64) -> HashSet<T>
    capacity(self) -> u64
    reserve(self, additional: u64) -> ()
    new() -> HashSet<T>
    from(array: [T]) -> HashSet<T>
    from_iter<I: Iterable<Item = T>>(source: I) -> HashSet<T>
    insert(self, value: T) -> bool
    clear(self) -> ()
    iter(self) -> HashSetIter<T>
}
```

`map[key]` reads a required value and traps on a miss. Use `get` for a
recoverable lookup. `HashMap` implements `IndexSet<K, V>`: `map[key] = value`
inserts or replaces without a prior read. Use `insert` to obtain the previous
value, if any. Compound assignment reads after the RHS and traps if the key
is then absent. Set insert reports new membership. Clear returns unit.
Map remove returns Option<V>; set remove returns bool. Traversal order is unspecified;
equal map keys keep the last inserted value. HashMap supports shallow array
snapshots through `from_entries` and `to_entries`. Both hash collections
implement Default and conditional Eq. HashSet.from is inherent.

**Draft — gap**:

```text
HashMap<K: Eq + Hash, V> {
    try_reserve(self, additional: u64) -> Result<(), ReserveError>
    shrink_to_fit(self) -> ()
}
HashSet<T: Eq + Hash> {
    try_reserve(self, additional: u64) -> Result<(), ReserveError>
    shrink_to_fit(self) -> ()
    retain(self, keep: fn(T) -> bool) -> ()
    extend<I: Iterable<Item = T>>(self, source: I) -> ()
}
```

Capacity is a concrete-storage capability, not a universal Map/Set requirement.
Concrete Vec, HashMap and HashSet support conditional content PartialEq
and Eq. None supplies content Hash. See the [bounds](spec/collection-access.md#content-protocols-and-helpers).

## 7. IndexMap and IndexSet

`IndexSet<T>` here means a proposed insertion-ordered **collection**. The
installed [`core::ops::IndexSet<K, V>`](spec/builtins.md#indexing-protocols)
(and its `std::ops` re-export) is a two-parameter **write trait**: it permits
`map[key] = value`, not `IndexSet::new()` or ordered traversal. Std exports
neither ordered collection. The proposed name must not obscure the trait.

**Draft — requested**, not implemented. Implement MutableMap/MutableSet and
Iterable, reusing the shared signatures rather than adding Runtime container cases.
Both the Index and BTree drafts use the [shipped insertion results](spec/collection-access.md#shared-interface-surface).

```text
IndexMap<K: Eq + Hash, V> {
    new() -> IndexMap<K, V>
    default() -> IndexMap<K, V>
    with_capacity(capacity: u64) -> IndexMap<K, V>
    from_iter<I: Iterable<Item = (K, V)>>(source: I) -> IndexMap<K, V>
    insert(self, key: K, value: V) -> Option<V>
    clear(self) -> ()
    iter(self) -> Iterator<(K, V)>
    get_index(self, index: u64) -> Option<(K, V)>
    index_of_key(self, key: K) -> Option<u64>
    first(self) -> Option<(K, V)>
    last(self) -> Option<(K, V)>
    remove(self, key: K) -> Option<V>
    remove_index(self, index: u64) -> Option<(K, V)>
    swap_remove(self, key: K) -> Option<V>
    swap_remove_index(self, index: u64) -> Option<(K, V)>
}
IndexSet<T: Eq + Hash> {
    new() -> IndexSet<T>
    default() -> IndexSet<T>
    with_capacity(capacity: u64) -> IndexSet<T>
    from_iter<I: Iterable<Item = T>>(source: I) -> IndexSet<T>
    insert(self, value: T) -> bool
    clear(self) -> ()
    iter(self) -> Iterator<T>
    get_index(self, index: u64) -> Option<T>
    index_of(self, value: T) -> Option<u64>
    first(self) -> Option<T>
    last(self) -> Option<T>
    remove(self, value: T) -> bool
    remove_index(self, index: u64) -> Option<T>
    swap_remove(self, value: T) -> bool
    swap_remove_index(self, index: u64) -> Option<T>
}
```

Proposed behavior:

- New keys append; overwriting a value/duplicate insertion keeps the position and
  originally stored equal key/member. Remove then reinsert appends.
- Ordinary remove preserves order and may shift O(n) entries. Swap removal explicitly
  sacrifices order. Positions are not stable handles; get_index avoids ambiguity
  when K itself is an integer.
- Example: insert keys 30,10,20; replace 10; remove/reinsert 10. Orders are 30,10,20;
  30,10,20; then 30,20,10.
- Capacity/keys/values/retain/set algebra should follow the suitable shared drafts;
  sorting/move_index/swap_indices are later optional APIs, not initial requirements.
- Prefer order-independent content equality/hash; positional equality needs a
  distinct name. Cursor invalidation on replacement versus structural edits must
  be specified. These are decisions to approve, not current runtime guarantees.

The indexmap layout is a reference, not an installed Rust backing store or
evidence that ordinary Rust Hash/Eq callbacks support Script reentry.

## 8. BTreeMap and BTreeSet

**Draft — requested**, not implemented. Implement MutableMap/MutableSet and
Iterable with ascending traversal. Ord defines membership equivalence via Equal
and must agree with Eq; membership does not require Hash.

```text
BTreeMap<K: Ord, V> {
    new() -> BTreeMap<K, V>
    default() -> BTreeMap<K, V>
    from_iter<I: Iterable<Item = (K, V)>>(source: I) -> BTreeMap<K, V>
    insert(self, key: K, value: V) -> Option<V>
    clear(self) -> ()
    iter(self) -> Iterator<(K, V)>
    first(self) -> Option<(K, V)>
    last(self) -> Option<(K, V)>
    pop_first(self) -> Option<(K, V)>
    pop_last(self) -> Option<(K, V)>
    range<R: RangeBounds<K>>(self, bounds: R) -> Iterator<(K, V)>
    lower_bound(self, bound: Bound<K>) -> Option<(K, V)>
    upper_bound(self, bound: Bound<K>) -> Option<(K, V)>
}
BTreeSet<T: Ord> {
    new() -> BTreeSet<T>
    default() -> BTreeSet<T>
    from_iter<I: Iterable<Item = T>>(source: I) -> BTreeSet<T>
    insert(self, value: T) -> bool
    clear(self) -> ()
    iter(self) -> Iterator<T>
    first(self) -> Option<T>
    last(self) -> Option<T>
    pop_first(self) -> Option<T>
    pop_last(self) -> Option<T>
    range<R: RangeBounds<T>>(self, bounds: R) -> Iterator<T>
    lower_bound(self, bound: Bound<T>) -> Option<T>
    upper_bound(self, bound: Bound<T>) -> Option<T>
}
```

Here the proposed lower_bound is the first item satisfying the lower constraint,
and upper_bound the last satisfying the upper constraint. Included/Excluded select
inclusive/exclusive comparisons; Unbounded selects first/last respectively. These
are value lookups, not Rust borrowed cursor APIs. Exact names and invalid-range
behavior remain review items. Range results would be owned live revision-checked
cursors, not escaping tree loans or whole-tree snapshots.

Target complexity: O(log n) lookup/update and O(log n + k) traversal of k range
entries, excluding user callback costs. Do not restart at the root on every next.
For the Index example, BTree traversal remains 10,20,30 after replacement/reinsertion.
Keys' ordering-relevant state must remain stable through aliases and reload; no
automatic rebuild is promised when an Ord body changes.

Generic script Ord may fail, allocate and reenter. The historical fixed-i32 NC fixture
used Rust Ord and did not prove this general case. Use a callback-compatible tree
algorithm or audited adaptation, never a hidden global context or panic as the
ordinary comparison error channel. Content equality/hash are separate conditional
contracts. **Deferred:** split_off/append/merge, editable entries and rank/select.

## 9. VecDeque and other collections

### VecDeque: double-ended sequence

**Implemented** in [VecDeque](../library/std/std/collections/sequence/deque.kgr):

```text
VecDeque<T> {
    new() -> VecDeque<T>
    capacity(self) -> u64
    reserve(self, additional: u64) -> ()
    reserve_exact(self, additional: u64) -> ()
    with_capacity(capacity: u64) -> VecDeque<T>
    from_iter<I: Iterable<Item = T>>(source: I) -> VecDeque<T>
    len(self) -> u64
    is_empty(self) -> bool
    front(self) -> Option<T>
    back(self) -> Option<T>
    get(self, index: u64) -> Option<T>
    push_front(self, value: T) -> ()
    push_back(self, value: T) -> ()
    extend<I: Iterable<Item = T>>(self, source: I) -> ()
    rotate_left(self, count: u64) -> ()
    rotate_right(self, count: u64) -> ()
    pop_front(self) -> Option<T>
    pop_back(self) -> Option<T>
    clear(self) -> ()
    iter(self) -> DequeIter<T>
}
```

Deque implements `Index<u64, Output = T>` and `IndexSet<u64, T>` without
implementing `List` or `MutableList`. [Replacement](spec/collection-access.md#vecdequet)
uses a logical offset from the front and preserves cursor validity. Deque also
implements `Iterable`, `FromIterator` and `Default`, with `PartialEq`, `Eq`
and `Debug` conditional on the corresponding element protocols.

### BinaryHeap

**Implemented** in [BinaryHeap](../library/std/std/collections/heap.kgr):

```text
BinaryHeap<T: Ord> {
    new() -> BinaryHeap<T>
    from_iter<I: Iterable<Item = T>>(source: I) -> BinaryHeap<T>
    len(self) -> u64
    is_empty(self) -> bool
    peek(self) -> Option<T>
    push(self, value: T) -> ()
    pop(self) -> Option<T>
    clear(self) -> ()
    iter(self) -> BinaryHeapIter<T>
}
```

See [priority queues and bit sets](spec/collection-access.md#priority-queues-and-bit-sets)
for iteration and recovery after interrupted ordering.

### BitSet

[BitSet](../library/std/std/collections/bit_set.kgr) stores dense `u64` indices.
It provides `new`, `Default`, `insert`, `remove`, `contains`, `len`, `is_empty`,
`first`, `last`, `clear` and ascending `Iterable` traversal.
**Deferred:** separate Stack/Queue wrappers, LinkedList, concurrent/persistent/weak
collections, escaping entries, drain/splice/extract iterators and mutable views.
Such APIs need concrete demand and traced lifetime/partial-consumption contracts.

## 10. Iteration, algorithms and grouping

### Iteration and construction

**Implemented** — [iteration](../library/core/core/iter.kgr):

```text
trait Iterator {
    type Item
    next(self) -> Option<Self::Item>
}
trait Iterable {
    type Item
    type Iter: Iterator<Item = Self::Item>
    iter(self) -> Self::Iter
}
trait FromIterator<T> {
    from_iter<I: Iterable<Item = T>>(source: I) -> Self
}
trait Sum<T> {
    sum<I: Iterable<Item = T>>(source: I) -> Self
}
trait Product<T> {
    product<I: Iterable<Item = T>>(source: I) -> Self
}
```

The applied `Iterator` interface and the adapters return
themselves at the current position. In the blocks below, `I` denotes
the cursor type and `T` abbreviates `I::Item`.

**Implemented** — shared Iterator adapters and consumers.
Call `iter()` first on an Iterable container.

```text
IteratorExt for I: Iterator {
    map<U>(self, transform: fn(T) -> U) -> MapIterator<I, U>
    filter(self, predicate: fn(T) -> bool) -> FilterIterator<I>
    filter_map<U>(self, transform: fn(T) -> Option<U>) -> FilterMapIterator<I, U>
    take(self, count: u64) -> TakeIterator<I>
    skip(self, count: u64) -> SkipIterator<I>
    enumerate(self) -> EnumerateIterator<I>
    zip<R: Iterable>(self, other: R) -> ZipIterator<I, R::Iter>
    chain<R: Iterable<Item = T>>(self, other: R) -> ChainIterator<I, R::Iter>
    collect<C: FromIterator<T>>(self) -> C
    fold<A>(self, initial: A, step: fn(A, T) -> A) -> A
    flat_map<R: Iterable>(self, transform: fn(T) -> R) -> FlattenIterator<MapIterator<I, R>, R>
    flatten(self) -> FlattenIterator<I, T> where T: Iterable
    take_while(self, predicate: fn(T) -> bool) -> TakeWhileIterator<I>
    skip_while(self, predicate: fn(T) -> bool) -> SkipWhileIterator<I>
    nth(self, index: u64) -> Option<T>
    last(self) -> Option<T>
    reduce(self, combine: fn(T, T) -> T) -> Option<T>
    min(self) -> Option<T> where T: Ord
    max(self) -> Option<T> where T: Ord
    min_by(self, compare: fn(T, T) -> Ordering) -> Option<T>
    max_by(self, compare: fn(T, T) -> Ordering) -> Option<T>
    min_by_key<K: Ord>(self, key: fn(T) -> K) -> Option<T>
    max_by_key<K: Ord>(self, key: fn(T) -> K) -> Option<T>
    position(self, predicate: fn(T) -> bool) -> Option<u64>
    try_fold<A, E>(self, initial: A, step: fn(A, T) -> Result<A, E>)
        -> Result<A, E>
    try_for_each<E>(self, action: fn(T) -> Result<(), E>) -> Result<(), E>
    sum<S: Sum<T>>(self) -> S
    product<P: Product<T>>(self) -> P
}
Iterator<Item = T> {
    count(self) -> u64
    find(self, predicate: fn(T) -> bool) -> Option<T>
    any(self, predicate: fn(T) -> bool) -> bool
    all(self, predicate: fn(T) -> bool) -> bool
    for_each(self, action: fn(T) -> ()) -> ()
}
```

The adapters are ordinary Script objects. Consumers drive traversal;
no universal reentry guard rejects a nested `next`. Copies of existing cursors share
progress; arbitrary iterators are not universally fused. Zip pulls left before
right and does not undo a left read when the right side ends. Structural mutations
commit before invalidating subsequent affected reads; short-circuit consumers do
not make an extra read merely to detect invalidation.

### Sorting, filtering and content comparison

**Implemented** in [list extensions](../library/std/std/collections/sequence.kgr),
[Vec](../library/std/std/collections/sequence/vec.kgr) and
[content comparison](../library/std/std/collections/comparison.kgr):

```text
ListExt<T> for List<T> {
    sorted(self) -> List<T> where T: Ord
    sorted_by(self, compare: fn(T, T) -> Ordering) -> List<T>
    sorted_by_key<K: Ord>(self, key: fn(T) -> K) -> List<T>
}
MutableList<T> {
    sort_by(self, compare: fn(T, T) -> Ordering) -> ()
}
MutableListExt<T> for MutableList<T> {
    sort(self) -> () where T: Ord
    sort_by_key<K: Ord>(self, key: fn(T) -> K) -> ()
}
list_content_equal<T: PartialEq>(left: List<T>, right: List<T>) -> bool
set_content_equal<T: Eq>(left: Set<T>, right: Set<T>) -> bool
map_content_equal<K: Eq, V: PartialEq>(left: Map<K, V>, right: Map<K, V>) -> bool
```

- Sort mutates and returns unit, including on Vec. Sorted returns List, not a
  concrete Vec in its declaration. Sorting is stable.
- Key selectors run during comparisons, not through a hidden cached-key prepass.
- Generic `reversed`, `distinct`, `reverse`, `retain`, and `dedup` remain
  deferred. Concrete `Vec.reverse`, `Vec.retain` and `Vec.dedup` are available;
  `dedup` removes only consecutive equal elements.
- A struct needs Ord for sort(), but sort_by can supply a comparator directly.
  Hash containers require Eq + Hash, trees Ord; merely storing a struct in Vec
  or applying for_each/retain does not require those protocols.

### Additional adapters and consumers

The following signatures target [iterator cursors](spec/builtins.md#iteration-protocols),
not containers. `std::collections` owns the three `Vec`-producing extensions.

| Cursor item | Consumer | Result |
| --- | --- | --- |
| `String` | `join(separator: String)` | `String` |
| `T` | `partition(predicate: fn(T) -> bool)` | `(Vec<T>, Vec<T>)` |
| `(A, B)` | `unzip()` | `(Vec<A>, Vec<B>)` |
| `Result<T, E>` | `try_collect()` | `Result<Vec<T>, E>` |

**Draft — gap** — a destination-generic `try_collect<C>` remains open.
Other proposals use the result iterator notation from section 5:

```text
Iterable<Item = T> {
    step_by(self, step: u64) -> Iterator<T>
}
Iterable<Item = Option<T>> {
    collect_option<C: FromIterator<T>>(self) -> Option<C>
}
```

The implemented fallible consumers return Result and stop at the first Err.
Extrema retain the first tied item and evaluate keys once per item.
Step size zero still needs an explicit contract.

**Draft — gap** — global grouping and aggregation:

```text
Iterable<Item = T> {
    group_by<K: Eq + Hash>(self, key: fn(T) -> K) -> IndexMap<K, Vec<T>>
    count_by<K: Eq + Hash>(self, key: fn(T) -> K) -> IndexMap<K, u64>
    associate_by<K: Eq + Hash>(self, key: fn(T) -> K) -> IndexMap<K, T>
    chunk_by(self, same_group: fn(T, T) -> bool) -> Iterator<Vec<T>>
}
```

Proposed group_by calls key once per element, preserves first-seen group order and
source order inside each group. For `[a1, b1, a2]` with keys `[A, B, A]`, the result
is `{A: [a1, a2], B: [b1]}`. Chunk_by groups adjacent runs instead. Associate_by
provisionally keeps the last value for an equal key at the key's first position.
These are materialized IndexMap results, not universal destination-polymorphic
contracts; destination flexibility remains a design choice.

**Draft — candidate** — cursor tools:

```text
Iterable<Item = T> {
    inspect(self, action: fn(T) -> ()) -> Iterator<T>
    fuse(self) -> Iterator<T>
    peekable(self) -> Peekable<T>
}
Peekable<T>: Iterator<Item = T> {
    peek(self) -> Option<T>
}
```

Peekable is a proposed traced adapter, not a borrowed reference. **Deferred:**
double-ended/exact-size capability protocols, arbitrary reverse traversal,
specialized streaming adapters and cached-key sorting. Do not silently buffer an
entire source to simulate a capability it does not have.

## 11. Ranges

**Implemented in core** — [ranges and their bounds](../library/core/core/ops.kgr):

```text
Bound<T> = Included(T) | Excluded(T) | Unbounded
trait RangeBounds<T> {
    start_bound(self) -> Bound<T>
    end_bound(self) -> Bound<T>
}

a..b    : Range<T>
a..=b   : RangeInclusive<T>
a..     : RangeFrom<T>
..b     : RangeTo<T>
..=b    : RangeToInclusive<T>
..      : RangeFull
```

[Range syntax](spec/builtins.md#range-values-and-bounds) constructs Script
value structs with a public `val` field for each supplied endpoint (`start`,
`end` or both). `RangeFull` has no fields or type parameter. Construction and
`RangeBounds<T>` do not require ordering or stepping. Only `Range<T>` and
`RangeInclusive<T>` over the eight fixed-width integers support Core iteration.
Each explicit `iter()` creates an independent `RangeCursor<T>`.
A direct `for i in 1..=3` visits 1, 2 and 3 without a cursor.
`1..` supplies bounds but no Core cursor.
The [Std re-exports](../library/std/std/ops.kgr) do not add methods.

**Draft — gap** — neither `RangeBounds::contains` nor either range's
`is_empty` is declared. These are proposed signatures, not iterator methods:

```text
RangeBounds<T> {
    contains(self, value: T) -> bool where T: PartialOrd
}
Range<T> { is_empty(self) -> bool where T: PartialOrd }
RangeInclusive<T> { is_empty(self) -> bool where T: PartialOrd }
```

Partial-order incomparability must be specified. Collection range consumers have
their own units and ownership contracts. **Deferred:** stepping over user-defined
or floating-point types and bound-transformation utilities without a concrete consumer.

## 12. Async, time and randomness

### Existing task foundation

`core::task` owns task declarations and [Future composition](spec/builtins.md#structured-future-combinators):

```text
TaskScope {
    spawn<T>(self, future: Future<T>) -> Result<Task<T>, SpawnError>
}
Task<T> { cancel(self) -> () }
SpawnError = ScopeClosed | CapacityExceeded | DispatchUnavailable

join<A, B>(left: Future<A>, right: Future<B>) -> Future<(A, B)>
try_join<A, B, E>(left: Future<Result<A, E>>, right: Future<Result<B, E>>)
    -> Future<Result<(A, B), E>>
```

The host creates TaskScope. Pass the cold Future directly to spawn. Future is
cold/single-drive and has no method surface; `.await` is syntax, not await(). Task
supports repeat awaits. Runtime remains single-driver and Send + !Sync.
`join` treats both outputs as data. `try_join` returns the first observed `Err`
with its payload after sibling cleanup. Traps and cancellation remain separate
[execution failures](architecture/async.md#failure-and-cancellation).

**Draft.** See [timers and composition](plans/stdlib/time.md#timers-and-composition)
for bounded fan-in, race and select. Existing pair operations keep their
current lifecycle. The proposed ordered outputs use fixed arrays.

### Pure time values and explicit providers

[Time and tasks](plans/stdlib/time.md) separates pure Duration, Timestamp and
calendar values from installed clocks, timers and rule databases. The
new types and services are proposals.

### Randomness

**Implemented** in [`std::random`](../library/std/std/random.kgr):

```text
Rng {
    from_seed(seed: u64) -> Rng
    next_u64(self) -> u64
    next_u32(self) -> u32
    next_f64(self) -> f64
    next_f32(self) -> f32
    next_bool(self) -> bool
    range_i64(self, min: i64, max: i64) -> i64
    range_u64(self, min: u64, max: u64) -> u64
    choose<T>(self, values: Vec<T>) -> Option<T>
}
shuffle<T>(rng: Rng, values: Vec<T>) -> ()
```

See [deterministic random streams](spec/builtins.md#deterministic-random-streams)
for range errors, reproducibility and cancellation. An entropy provider or
cryptographic RNG is not installed by this module.

## 13. Formats and optional packages

**Implemented** — [`std::json`](spec/json.md): bounded `JsonValue` and
`JsonError`, `parse`, `parse_with_limits`, `stringify`, `stringify_pretty`, and
explicit `ToJson` / `FromJson` conversions. JSON values are ordinary script data,
not Runtime reflection values or host-side Serde records.

See the [shared conversion proposal](plans/stdlib/data.md#shared-conversion-model)
before introducing additional JSON-specific implementations. [Format
adapters](plans/stdlib/data.md#text-formats), [byte operations](plans/stdlib/data.md#bytes-codecs-and-matching),
[URL and UUID](plans/stdlib/services.md#url-and-identifiers) and
[optional products](plans/stdlib/packages.md) remain drafts.

Persisted hashes and serialized ordering must not depend accidentally on runtime
lookup hashes or unspecified hash-container traversal. Code identity and arbitrary
host/runtime handles are not portable data by default.

## 14. Host services and tooling

**Implemented boundary, not ordinary generic library declarations:** typed Native
registration, checked Host root/path access, retained opaque objects and host waits.
The standard library does not install generic script reference wrappers, a filesystem,
a network stack or unrestricted Rust references.

There is no script reflection module. The legacy compiler helpers were retired
without replacement. Existing Rust Host and debugger inspection remains separate;
[script reflection](spec/reflection.md#optional-script-reflection) needs its own design.

**Structured logging.** [`std::log`](spec/builtins.md#structured-logs) uses an explicitly installed sink. It is independent of the six-group bundle.

**Separately installed text output:** `std::io::print(message: String)` writes
without adding a newline; `std::io::println(message: String)` adds one. Both
return unit. Neither function is in the prelude. The SDK's
[`with_stdlib()`](spec/embedding-api.md#build-features-and-installation)
selects the output group with a default stdout sink. In contrast, direct
Runtime clients using [`portable::installation`](../crates/kagari-stdlib/src/portable.rs)
need to supply an output binding. Neither path implicitly grants input,
network or filesystem access.

The [application index](#application-api-index) records proposed modules.
[`kg test`](spec/toolchain-tools.md#script-testing) checks the selected
[package variant](spec/packages.md#test-selection) before filtering. It runs
synchronous tests serially with fresh actors; `-j` bounds compilation only.
Use [SDK suites](spec/embedding-api.md#script-test-suites) for Host bindings.
Keep Rust profiling, debugger inspection and editor exports with their
respective toolchain owners.

GC timing is not a close, flush or transaction boundary. Standardizing an interface
does not require bundling every provider or enabling it in every embedding.

## 15. Implementation boundaries

This is one catalog, not a second implementation queue. Before implementing a draft:

1. Select the canonical owner, [Cargo feature](plans/stdlib.md#rules-for-library-owners),
   prerequisites and prelude policy. Verify source-free installation and
   exclusion from a host that did not select the library.
2. Approve exact bounds, returns, units, eager/lazy behavior, callback order/count,
   normal errors versus traps and completed effects on failure. Do not weaken
   assertions or translate engine faults into arbitrary Result values.
3. Specify shared identity, readonly aliases, self-operations, cursor invalidation,
   key stability and reload behavior. Ordinary calls select current implementations;
   compatible reload does not promise automatic rehash/rebuild.
4. Implement generic containers as Script types over [typed GC storage](architecture/runtime.md#arrays-buffers-and-guards).
   Libraries own layout policy and algorithms. Runtime owns roots, checked access,
   scanning and accounting. Ordinary opaque Native storage must be closed; it
   cannot supply an open container layout or hide traced edges.
5. Retain extracted objects and trace internal edges/temporary work state; use short
   loans and complete publication barriers. No Rust borrow may survive script
   callbacks, allocation or an escaping iterator.
6. State compare/move/allocation costs and auxiliary space separately from arbitrary
   callback costs and actual GC work. No hidden whole-container retention snapshot,
   scalar boxing or repeated complete rescanning to simplify an algorithm.
7. Check u64-to-host sizing and platform limits; define backing charges, allocation
   failure and explicit external-resource cleanup on all exits.
8. Reuse semantic tests and generated declarations/docs; update implementation status
   only when the product is exposed. Detailed validation and progress belong to the
   activated implementation owner, not this catalog.

Index/BTree are useful generality checks for reordered buffers, node scans,
fallible comparisons and retained range cursors. They are **not** prerequisites
for [Script collections](implementation-roadmap.md#script-collections-and-concrete-native-bindings).
No deadlines, new PG/NC gates or expansion phases are added here.

### Comparative references and limits

- [indexmap 2.14.2](https://docs.rs/indexmap/2.14.2/indexmap/): insertion/current-order
  collections and positions; a candidate foundation, not a selected Cargo dependency
  or proof that its callbacks fit Kagari.
- [Rust BTreeMap](https://doc.rust-lang.org/std/collections/struct.BTreeMap.html):
  ordered membership, ranges and key stability. Rust Ord/borrowed iterators do not
  express fallible script calls and GC loans.
- [Rust collections](https://doc.rust-lang.org/std/collections/index.html): distinct
  sequence/hash/ordered/priority roles. Kagari retains its shared-object model.
