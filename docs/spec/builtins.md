# Language Foundation and Native Libraries

See the [core/alloc/std review](../review.md#core-alloc-and-std-library-boundary)
for the library boundary's rationale and validation status.

The foundation combines authored core and alloc modules with Runtime-owned Native
bindings. For example, `core::iter` declares traits, adapter types and Script
implementations in [iter.kgr](../../library/core/core/iter.kgr); using them on a
script-defined cursor needs no Native call. Declaration text alone does not install
a binding. Runtime obtains the core/alloc contracts from its
[verified core image](standard-declarations.md#core-image-and-bindings); optional
stdlib and application providers still require explicit installation.

Core supplies array and bounded integer range iteration. Alloc owns text
traversal and backing storage. Optional Std defines its collections
and their cursors as ordinary Script structs. See
[collection access](collection-access.md). The [language-owned contracts](standard-declarations.md#language-owned-contracts)
for arrays, tasks, Futures and Alloc storage are not a generic provider API.

## Namespaces and prelude

[`library/core`](../../library/core/) is the sole source owner of `kagari-core`
and `kagari-alloc`. The `core` and `alloc` aliases make their qualified paths
available without stdlib. Core-only analysis has no implicit prelude: write
`alloc::string::String` or import it explicitly to use `String` as a type name.
Alias availability alone does not make library modules or impls participate; see
[package checking](packages.md#checking-and-host-entries). [`library/std`](../../library/std/)
contributes only `kagari-std` modules. Its re-exports preserve definition
identities, including associated members, constructors, documentation and navigation.

| Canonical module | Declarations |
| --- | --- |
| `core::ops` | Operator traits, Index, IndexSet, Fn, collection literal protocols, Try, FromResidual, ControlFlow, RangeBounds, range types and Bound |
| `core::cmp` | PartialEq, Eq, PartialOrd, Ord and Ordering |
| `core::hash` | Hash |
| `core::fmt` | Debug, Display, Number, Radix and Real |
| `core::panic` | `panic`, `todo`, `unreachable`, `assert`, `assert_eq`, `assert_ne`, `assert_approx_eq`, `assert_with`, `assert_eq_with` and `assert_ne_with`. See [explicit failures](failure-semantics.md#explicit-script-failures). |
| `core::convert` | From, Into, TryFrom and TryInto |
| `core::iter` | Iterator, Iterable, IteratorExt, FromIterator, Sum, Product and authored lazy adapter types |
| `core::str` | FromStr |
| `core::default` | Default |
| `core::num` | ParseError, TryFromIntError, scalar conversions, defaults, parsing, aggregation, integer policies and float utilities |
| `core::char` | CharTryFromError, conversions, predicates, widths, digits and case mappings |
| `core::array` | Fixed-length array `from_fn`, `fill`, `copy`, `copy_from`, `copy_within`, `len`, `is_empty`, `Index<u64>`, `IndexSet<u64, T>`, `Iterable` and conditional `PartialEq` |
| `core::option`, `core::result` | Option and Result |
| `core::future` | Cold single-drive Future |
| `core::task` | Task, TaskScope, SpawnError and cold two-input join/try_join |
| `alloc::buffer` | `Buffer<T>` and `Guard` for Script-owned storage and synchronous access control |
| `alloc::string` | String scalar declaration, default, text operations, UTF-8 errors, cursors and StringBuilder |
| `std::collections` | List/MutableList, Map/MutableMap and Set/MutableSet interfaces; Vec, VecDeque, HashMap, HashSet, IndexMap, OrderedSet, BTreeMap, BTreeSet, BinaryHeap, BitSet, their cursors and CollectExt |
| `std::math` | `FloatMath` for `f32` and `f64`, width-specific constants, `gcd` and `lcm` |
| `std::random` | Explicitly seeded `Rng`, `choose_weighted` and in-place `shuffle` |
| `std::time` | [Nonnegative durations](#durations); no clock or scheduler |
| `std::digest` | [CRC-32 and SHA-256](#byte-digests) |
| `std::bytes`, `std::binary`, `std::hex`, `std::base64` | [In-memory byte codecs](#in-memory-byte-codecs) |
| [`std::debug`](error-reporting.md#explicit-script-backtraces) | `Backtrace::capture()` saves the current script stack as text; import `Backtrace` explicitly |
| [`std::json`](json.md) | Bounded JSON DOM, parser, formatter and explicit conversion traits |
| [`std::log`](embedding-api.md#build-features-and-installation) | Structured events for an explicitly installed sink |
| `std::io` | Host-backed `print(String)` and `println(String)`, installed separately |

Corresponding `std::ops`, `std::cmp`, `std::hash`, `std::fmt`, `std::convert`,
`std::iter`, `std::str`, `std::default`, `std::num`, `std::char`, `std::array`,
`std::option`, `std::result`, `std::future` and `std::string` expose the canonical
declarations through checked re-exports.
`std::task` exposes the `core::task` declarations, including `join` and `try_join`.
The package/module spelling does not change Kagari's GC or shared-object semantics.
There is no installed `core::language` module or ArrayList declaration.

Selecting the optional authored standard library can add `std::prelude` to
project and loose client packages. The SDK bundle convenience API makes that
source selection alongside, but independently of, Rust execution bindings. The editor
selects embedded sources through the [optional profile](packages.md#editor-declaration-exports).
With no profile the editor offers the full inventory. The following list
describes the full prelude. Collections supplies `Vec` and `CollectExt`, and Math supplies
`FloatMath` only when their respective groups are selected.

`std::prelude` explicitly exports Vec, Iterator, Iterable, IteratorExt, FromIterator, PartialEq,
Eq, PartialOrd, Ord, From, Into, TryFrom, TryInto, Default, Fn, Option, Result, Some, None,
Ok, Err, String, Future, Task, TaskScope, SpawnError, FloatMath, panic, todo, unreachable, assert,
assert_eq, assert_ne, assert_approx_eq, assert_with, assert_eq_with, assert_ne_with and
CollectExt. The task functions `join` and `try_join`
require an explicit import or qualified call. Iterable is a retained Kagari extension.
The selected prelude participates as a module dependency. Its public type and value
names are weak private bindings, not written imports or implicit re-exports. Local
declarations, explicit imports and globs take precedence.

`async fn`, async blocks and async closures use the authored
[`core::future::Future`](../../library/core/core/future.kgr) by its exact declaration
identity, even without stdlib. These constructs make that owner participate without
bringing a bare `Future` into scope. Written types still use ordinary name lookup:
without stdlib, import `core::future::Future` or write the qualified type path.

Operators use their checked language roles independently of name imports; writing
an explicit operator trait bound or implementation requires that name in scope.
Hash, Debug, Display, operator traits other than Fn, collection interfaces,
Ordering, range types, RangeBounds and error types require imports or qualified
names. [Range expressions](syntax.md#range-expressions) need neither.
New public library declarations do not automatically enter the prelude.
In particular, text output requires an explicit [I/O provider](host-interop.md#function-registration)
and an import such as `use std::io::println;` or a qualified call.
Generic operation requirements use [ordinary trait bounds](traits.md#operation-specific-bounds),
not compiler-recognized numeric constraint names.

## Structured logs

[`std::log`](../../library/std/std/log.kgr) requires an [installed sink](embedding-api.md#build-features-and-installation),
independent of text output. `enabled(level, target)` queries the sink.
`write(level, target, message, fields)` returns `Result<(), LogError>`.
`trace`, `debug`, `info`, `warn` and `error` take one String and use the
corresponding `Level`, target `"app"` and no fields. An event preserves field
order and repeated keys. Each `Field` has a String key and a `Value` of
`Text(String)`, `Int(i64)`, `Uint(u64)`, `Float(f64)` or `Flag(bool)`.

Arguments are eager. Guard expensive work with `enabled`; `write` still
checks the filter itself. Filtering returns `Ok(())` without delivery.
Rejection returns `Err(LogError::Rejected)`. Success does not guarantee a
flush. Redaction, buffering, timestamps and rotation belong to the sink;
logging grants no file, stream or clock access.

## Structured Future combinators

The foundation reserves two generic operations in `core::task`:

```text
join<A, B>(left: Future<A>, right: Future<B>) -> Future<(A, B)>
try_join<A, B, E>(left: Future<Result<A, E>>, right: Future<Result<B, E>>)
    -> Future<Result<(A, B), E>>
```

Construction evaluates the two argument expressions in ordinary left-to-right order
but does not start either Future. For example, `core::task::join(async { read_a().await },
async { read_b().await }).await` permits both IO waits to be pending without creating
public Tasks. Awaiting starts both branches cooperatively, returns values
in input order, and completes local cleanup before exposing the result. `join`
does not inspect Result values. `try_join` returns `Err(e)` with the first observed
error payload, or `Ok` of both success values. A selected `Err` closes the
unfinished sibling before publication; an execution failure closes
siblings and terminates the parent for either combinator. Execution
failures and cancellation are not converted to E. Duplicate/already-awaited Future
operands trap; nested Future outputs are not flattened. See the
[execution contract](execution.md#structured-two-input-composition) for admission,
cycle checks, bounds, shared Task waits and cancellation ownership.

## Foundation trait inventory

Core supplies 44 traits without optional stdlib. The table also lists the six
Std collection interfaces, `CollectExt` and `FloatMath`. Declaration availability does not
by itself imply a matching executable binding.

| Family | Traits |
| --- | --- |
| Optional std library | List, MutableList, Map, MutableMap, Set, MutableSet, CollectExt, FloatMath |
| Iteration | Iterator, Iterable, IteratorExt |
| Equality and hashing | PartialEq, Eq, Hash |
| Ordering | PartialOrd, Ord |
| Arithmetic | Add, Sub, Mul, Div, Rem |
| Bitwise and shifts | BitAnd, BitOr, BitXor, Shl, Shr |
| Unary operators | Neg, Not |
| Indexing and calls | Index, IndexSet, Fn |
| Collection literals | CollectionLiteral, FromElements, FromEntries, FromRepeat |
| Ranges | RangeBounds |
| Formatting | Debug, Display, Number, Radix, Real |
| Conversion | From, Into, TryFrom, TryInto |
| Propagation | Try, FromResidual |
| Parsing | FromStr |
| Construction and aggregation | Default, FromIterator, Sum, Product |

The [foundation ownership partition](../architecture.md#core-trait-inventory) has
31 compiler-recognized core traits, thirteen ordinary core traits and six optional
collection interfaces. `CollectExt` and `FloatMath` are ordinary Std extension
traits, not language roles. Sema checks role identity and shape on the authored declarations.
Providers can reference these traits and supply closed Native implementations
where permitted, but cannot redefine them. Algorithms and additional containers
remain separate from trait declarations. Try, FromResidual and ControlFlow require
explicit imports; they are not prelude additions.

## Default construction

`core::default::Default` is an ordinary core-library trait, also exported through
`std::default` and the prelude. It declares required static `fn default() -> Self`;
it has no language role, implicit implementation or special runtime constructor.
User types implement it explicitly and use ordinary static calls:

```text
struct Count { val value: i32 }
impl Default for Count { fn default() -> Self { Count { value: 42 } } }
val direct = Count::default();
val contextual: Count = Default::default();
fn make<T: Default>() -> T { T::default() }
```

The trait is static-only, not an interface value type. Core implements it for
`Option<T>`, returning `None` without requiring `T: Default`. Core and alloc
supply scalar defaults. Unit, false, numeric zero (positive zero for floats)
and the [character default](#character-scalar) are ordinary Core trait bodies.
String construction returns an empty string under the usual allocation rules. Std supplies fresh empty `Vec<T>`, `VecDeque<T>`,
`HashMap<K, V>`, `HashSet<T>`, `IndexMap<K, V>`, `OrderedSet<T>`, `BinaryHeap<T>`
and `BitSet` values under their normal construction bounds.
Other types need an explicit implementation. No tuple/array,
Result, host/view or implicit user-struct implementations are supplied.
Default does not zero-initialize arbitrary types or enable derive or enum default
selection. [Struct update](syntax.md#struct-update-expressions) is a separate ordinary
construction form; its base may use Default or any eligible struct expression.

## Core Builtin Types

The language and explicitly installed library together expose:

- `()`
- `bool`
- `char`
- signed integers: `i8`, `i16`, `i32`, `i64`
- unsigned integers: `u8`, `u16`, `u32`, `u64`
- floating-point numbers: `f32`, `f64`
- `String`
- builtin fixed-length `[T]` arrays
- Alloc backing storage `Buffer<T>` and `Guard`
- optional Std `List<T>`, `Map<K, V>`, `Set<T>` and their mutable interfaces
- optional Std [collection structs](collection-access.md)
- tuples
- user-defined structs and enums
- trait/interface value types
- `Option<T>`
- `Result<T, E>`
- `Future<T>` (cold script/native producer values and explicit await through the owned driver)

The numeric types have fixed widths on every target. There are no machine-width
integer types or aliases. Standard lengths, capacities, indices and logical counts
use `u64`; signed 64-bit numeric contracts use `i64`. This does not change
user-defined Index parameter types or introduce implicit numeric conversions.
The semantics do not import Rust ownership or borrowing. Physical storage remains
subject to [machine and resource boundaries](runtime.md#machine-and-resource-boundaries).

## Character scalar

`char` is exactly one Unicode scalar: U+0000 through U+10FFFF, excluding the
surrogate range U+D800 through U+DFFF. It is not a byte, UTF-16 code unit,
grapheme cluster or alias of `u32`. It follows ordinary scalar value-copy/clone
semantics; assigning or passing a character does not allocate a shared object.
Its exact type is preserved in fields, generic containers and persistent statics.
Changing a static from `char` to `u32` is not a compatible reload type change.

The minimal protocols are PartialEq/Eq, PartialOrd/Ord, Hash, Display, Debug and
Default. Equality compares scalar values, ordering is by scalar value and equal
characters hash equally. Display emits the scalar's UTF-8 text. Debug emits a
single-quoted escaped character using Rust's character Debug escape policy (for
example, NUL is `'\0'`, newline is `'\n'` and an apostrophe is `'\''`). Default
returns NUL, U+0000. This adds no new Copy/Clone trait declarations.

The exact character conversion declaration is fixed as follows (signatures only;
trait names refer to their canonical standard declarations):

```text
// In core::char; std::char re-exports this same enum, not a second type.
pub enum CharTryFromError {
    InvalidScalar,
}

impl Default for char {
    fn default() -> char;
}

impl From<char> for u32 {
    fn from(value: char) -> u32;
}

impl From<char> for String {
    fn from(value: char) -> String;
}

impl TryFrom<u32> for char {
    type Error = core::char::CharTryFromError;
    fn try_from(value: u32) -> Result<char, core::char::CharTryFromError>;
}
```

`CharTryFromError` has no type parameters and its only variant, `InvalidScalar`,
has no payload. It is not a prelude name. `u32::from(character)` returns the scalar
value; `String::from(character)` encodes that scalar as UTF-8. `char::try_from(value)`
returns `Err(core::char::CharTryFromError::InvalidScalar)` for surrogates or values
above U+10FFFF, otherwise `Ok(character)`. This is domain validation, not numeric
truncation. The `Into` and `TryInto` blanket methods call these implementations.

There is no implicit character/integer conversion or `as` cast in either direction,
character arithmetic, bitwise operation, increment, FromStr parsing, Sum or Product.
Character literal spelling and matching belong to [syntax](syntax.md#character-literals);
constant eligibility follows [the scalar const rules](traits.md#associated-constants).
[Character methods](../../library/core/core/char.kgr) distinguish Unicode
properties from ASCII tests. The Unicode predicates and case mappings use
the toolchain's Unicode tables. Case mapping one scalar returns a String
because it can expand, as in `'ß'.to_uppercase() == "SS"`. ASCII whitespace
covers space, tab, line feed, form feed and carriage return. `len_utf8` counts
bytes and `len_utf16` counts 16-bit units. Both return u64.

`to_digit(radix)` accepts ASCII 0–9 and letters of either case. The inverse
`char::from_digit(digit, radix)` emits lowercase letters. Both return None
when the digit is invalid or the radix is outside 2 through 36 inclusive.

## Bytes and byte arrays

A [byte-character literal](syntax.md#byte-literals), such as `b'A'` or `b'\xFF'`,
is an ordinary `u8`, not a new scalar type or a Unicode `char`. Its type is fixed
rather than inferred as another integer width. Existing `u8` operations and
explicit numeric conversions apply.

Cooked `b"..."` and raw `br"..."` / `br#"..."#` byte strings construct ordinary
mutable fixed-length `[u8]` arrays. Every evaluation allocates fresh array storage,
even for empty literals or repeated calls evaluating the same source expression.
Assignment, arguments and returns share an already constructed array's identity:
mutating an alias updates that array, but not another evaluation's result.
Content equality (`==`) compares bytes; identity (`===`) distinguishes storage,
including distinct empty arrays.

These arrays have normal indexed replacement and `u8` elements. `core::array`
supplies `len`, `is_empty`, `Iterable` and ordered content comparison.
Arrays do not grow or become Vec/List values implicitly. Byte arrays are not String values: NUL and FF are
valid payload bytes, with no UTF-8 validation or implicit text conversion. Literal
source content must be ASCII; cooked escapes can express any byte. Neither form
interpolates.
See [byte literal syntax](syntax.md#byte-literals) for escapes, delimiters and
multiline rules, and [collection contracts](collection-access.md) for array access.
Use `String::from_utf8` for [explicit decoding](#primitive-operations-and-formatting).

## In-memory byte codecs

The Bytes group requires only Core and Alloc. `std::bytes::Buffer` is a shared
append-only byte sequence, distinct from internal Alloc storage. `new()` and
`with_capacity(n)` start empty; `len()` counts bytes. `push(byte)` and
`extend(bytes)` copy into the sequence. `clear()` resets the length.
`to_array()` and successful `copy_range(start, end)` return fresh arrays;
the latter returns `Err(BoundsError)` unless `start <= end <= len()`.
A failed append does not expose a partial suffix.

`std::binary::Reader::new(bytes, order)` retains the input array (including
subsequent alias writes). `position()` and `remaining()` count bytes.
`Writer::new(order)` starts empty; `finish()` snapshots its contents.
For `Endian::Little` and `Endian::Big`, `read_` and `write_` methods cover
`u8/i8`, `u16/i16`, `u32/i32`, `u64/i64`, `f32/f64` (raw IEEE bits),
`bytes` (read a count into a fresh array or append a copy) and `var_u64`
(canonical unsigned LEB128 independent of order). Reads return `Result<T,
BinaryError>`; reject truncation, redundant final zero groups, continuation
past ten bytes and overflow. Construct the result before advancing. A failed
read leaves the cursor unchanged. Writes commit one complete item at a time.

`std::hex::encode(bytes)` emits lowercase; `decode(text)` accepts either case
and requires complete pairs. `std::base64::encode(bytes, alphabet, padding)`
and `decode(text, alphabet, padding)` use RFC 4648 `Alphabet::Standard` or
`Alphabet::UrlSafe` and `Padding::Required` or `Padding::Omitted`. Require
exact padding and zero unused tail bits. Neither decoder skips whitespace,
accepts another alphabet or replaces malformed input. Both return a fresh
`Ok([u8])` or `Err(DecodeError)` with a zero-based UTF-8 byte `offset`;
missing bytes point one past the input. Empty input round-trips.

## Byte digests

The independent `std::digest` group hashes bytes, not the process-local
`Hash` representation. `crc32(bytes)` returns an IEEE CRC-32 (`u32`, check
value `0xcbf43926` for `123456789`), suitable only for accidental corruption.
`sha256(bytes)` returns a fresh 32-byte SHA-256 digest in standard byte order.
Neither operation authenticates its input.

`Sha256::new()` starts an empty shared stream. `update(chunk)` consumes the
current bytes in order, retaining no input reference. A failed update leaves
the previous state intact. Reject a cumulative input exceeding the SHA-256
length domain (`2^61 - 1` bytes) before committing. `finish()` returns a
fresh snapshot without resetting or closing the stream. Repeated calls are
independent and a later update continues from the same prefix. The private
state is not a portable serialization format.

## Backing storage and guards

`alloc::buffer::Buffer<T>` provides fixed-capacity, GC-managed slots, not a
resizable array or a collection. `new(capacity)` fixes the physical extent;
`capacity()` reports it. The caller tracks which slots belong to the collection.
Scalar slots initially contain zero; releasing a scalar slot need not erase it.
Value struct slots follow managed vacancy even for empty or all-scalar
payloads. A positive-capacity Buffer of a value with a required `!`
field can contain only vacancies. Positive capacity for `Buffer<!>`
itself still traps. A fixed array built with `from_fn` and positive length
must attempt the first initializer even for an uninhabited value type,
subject to resource checks and cancellation.

Managed slots start vacant. Reading a vacancy traps; vacancy is not `None`.
`release(start, count)` clears managed edges so unused slots need not retain
objects. A fixed `[T]` instead contains a value at every valid index.

[`to_array(count)`](../../library/core/alloc/buffer.kgr) copies the first
`count` slots to a fresh fixed array. The count must fit the physical extent
and every managed slot in the prefix must be occupied. An invalid count or
a vacancy traps before publication. Vacancies after the prefix are allowed.
Subsequent slot replacement is independent. Referenced objects remain shared.
Validation and copying poll for cancellation in bounded chunks.

`fill(start: u64, count: u64, value: T)` returns `()` and writes the evaluated
value into each slot of `[start, start + count)`. References remain shared.
Require `start <= capacity` and `count <= capacity - start`; failure reports
`IndexOutOfBounds` without mutation. At capacity 8, `fill(8, 0, x)` succeeds,
`fill(7, 1, x)` initializes the last slot, and `fill(8, 1, x)` fails. A valid
empty range does nothing. Other slots keep their values or vacancies. The
call checks cancellation on entry when enabled, not during or after the edit.

`read`, `write`, `swap`, `copy`, `shift_right` and `shift_left` use checked
`u64` coordinates. Copying between buffers of the same element type preserves
vacancies and supports overlap. A right shift opens a position and writes the
incoming value; a left shift closes a gap and releases the trailing slot.
Bounds and type checks precede mutation. A finite move needs no internal
[cancellation poll](execution.md#opt-in-execution-cancellation).

`alloc::buffer::Guard` protects a logical owner across synchronous callbacks.
`check_read` and `check_write` check access without starting a scope. `probe`
permits nested reads but excludes writes; `exclusive` excludes alias access.
`leave` ends the matching scope. Frame cleanup restores prior access on failure
without undoing completed edits. See [Runtime storage](../architecture/runtime.md#arrays-buffers-and-guards).

## Collection Types

The complete [collection contracts](collection-access.md) define List/MutableList,
Map/MutableMap and Set/MutableSet. They are generic bounds and interface types.
Std supplies both the interfaces and concrete Script implementations. Arrays
are fixed length and independent of Std. `Vec` implements `MutableList`;
`VecDeque` has a separate double-ended API. `HashMap` and `HashSet` implement
`MutableMap` and `MutableSet` without promising insertion or sorted traversal
order. `IndexMap` and `OrderedSet` implement the same interfaces with
[insertion order](collection-access.md#insertion-ordered-hash-containers).
`BTreeMap` and `BTreeSet` implement them in [ascending key order](collection-access.md#sorted-maps-and-sets)
using `Ord` instead of hashing.
No compiler or VM dispatch recognizes these collection names.

The [equality and hashing contract](value-semantics.md#equality-and-hashing)
defines conditional implementations, explicit Struct/enum implementations and user obligations for
mutable keys. Keys and elements of both families of hash tables require the
checked `Eq + Hash` contracts; Map/Set interfaces do not:

- unit, bool, char, integers and String use value equality and hashing;
- Tuple, Option and Result compose the protocols of all members;
- user Structs and enums require explicit implementations;
- Array has conditional content PartialEq only, without Eq/Hash;
- Vec, VecDeque, HashMap and HashSet use their applicable Std content implementations;
  unsatisfied bounds reject comparison without an identity fallback. See
  [collection protocols and helpers](collection-access.md#content-protocols-and-helpers).

Float, collection-interface, Host handles and function values are not keys.
Conditional core enum eligibility checks every variant. A complete explicit user
enum protocol may ignore payloads which do not themselves implement Eq/Hash.
Objects referenced by keys are traced while the owning container is reachable.
Script owns table lookup even for builtin keys. Inserting an equal key preserves
the stored key and replaces the map value; duplicate set insertion keeps the
original member. The [key contract](value-semantics.md#hash-containers-and-user-obligations)
does not specify a callback trace. During key callbacks nested reads are allowed,
but same-table writes trap. Failure releases the probe guard and temporary roots
without committing the pending modification or undoing earlier effects.
Authors may explicitly choose identity equality with a consistent hash; key
stability remains the author's responsibility.

### JSON collections

[Std JSON](json.md) represents arrays as `Vec<JsonValue>` and objects as
`HashMap<String, JsonValue>`. Script builds and traverses these collections
through their public methods. Serialization tracks the active container path
by identity, so a cycle fails but two references to the same acyclic child
can both be written. Closed Native operations parse and format a private text
representation. The host's byte ceilings and the actor's managed allocation
limits are independent.

## Option and Result

`Option<T>` and `Result<T, E>` are standard enum types. `Err(e)` carries only
its declared payload. Constructing, storing, returning or propagating it does
not implicitly capture a source location or stack, or emit a diagnostic.

Their constructors `Some(value)`, `None`, `Ok(value)` and `Err(error)` are
available through the selected standard prelude, `Option::Some` / `Option::None`,
`Result::Ok` / `Result::Err`, and the `core::option` / `core::result` namespaces
(or their `std` re-exports).
Standard-module imports support aliases and wildcard imports for these variants.
User bindings take precedence over implicit prelude names. `None` has no payload
and is written without parentheses. Patterns use the same resolved identities,
including nested, alternative and binding-condition patterns.

Constructor type arguments come from payloads, body constraints, an explicit call
such as `Err::<i32, String>("missing")`, or an explicit owner such as
`Result<i32, String>::Err("missing")`. Missing unconstrained arguments
are diagnosed: give `val outcome: Result<i32, String> = Ok(42)` an annotation when
there is no surrounding expected type. Constructors are not first-class functions.

For standard Option-to-Option and Result-to-Result propagation, postfix `?`
evaluates its operand once, tests its variant directly and projects `v` from
`Some(v)` or `Ok(v)`. On `None` or `Err(e)` it returns early from the nearest
function or closure. A closure has its own return context. Postfix chaining
such as `read()?.field` and `nested??` is supported.

The enclosing success type may differ from the operand's. Propagating
`Result<T, E>` into `Result<U, F>` requires `F: From<E>` even though `Ok`
never runs the conversion. The checked types determine the failure path:

| Operand and return types | Action on failure |
| --- | --- |
| Identical `Option<T>` or identical `Result<T, E>` | Return the original carrier unchanged. |
| Only the success type changes | Construct `None` or `Err(e)` at the return type. The built-in identity conversion needs no call. |
| The Result error type changes, with or without a success type change | Call the selected `<F as From<E>>::from(e)` once, then construct `Err` with its result at the return type. |

The conversion uses one direct `From` implementation or generic bound. It does not
search conversion chains or fall back to `TryFrom`, and does not add conversions
to ordinary assignments, arguments or returns. Source errors are inferred before
conversion selection; an unconstrained error uses the enclosing error as a
fallback. An unconstrained closure error can likewise use the source error.
An independently constrained error is never changed to make a conversion fit.
A Script conversion runs in an ordinary frame, sharing root cancellation and execution storage.
Its effects are not rolled back if it traps; traps are not converted into Err.
There is no `throw`/`try`/`catch` or built-in Error value.
See [failure semantics](failure-semantics.md) for traps and termination, which
`?` cannot intercept, and the [executable example](../../examples/syntax/result-option.kgr).

### Branch selection and conversion

The [Option, Result and ControlFlow methods](../standard-library-inventory.md#2-option-result-and-controlflow)
are ordinary Core methods. For example, `lookup(id).map(|n| n * 2).unwrap_or(0)`
doubles a present value and returns zero on absence. `map_err` changes only
the error. `and_then` passes through absence or failure. `or_else` invokes
recovery only on that path. Callbacks run once on the selected branch and
never on the other. Arguments to `unwrap_or` and `ok_or` are eager, while
`unwrap_or_else` and `ok_or_else` defer the computation. `unwrap_or_default`
requires a default for the success payload and calls it only on absence or failure.

`map_or(default, map)` evaluates the default eagerly and maps only `Some`
or `Ok`. `map_or_else(fallback, map)` invokes only the selected callback;
the fallback takes no arguments for `None` and receives the error for `Err`.

`flatten` removes one layer of the same carrier, with the same error type
on both Result layers. `transpose` exchanges Option and Result, mapping
`None` to `Ok(None)`, `Some(Err(e))` to `Err(e)` and `Some(Ok(x))` to
`Ok(Some(x))`, or the reverse. No implicit error conversion or trap recovery
occurs. ControlFlow selectors and maps keep the distinction between Break
and Continue.

### Propagation protocols

[Core source](../../library/core/core/ops.kgr) owns the following declarations, also re-exported
by `std::ops`:

```kagari
pub enum ControlFlow<B, C> { Break(B), Continue(C) }
pub trait FromResidual<R> {
    fn from_residual(residual: R) -> Self;
}
pub trait Try: FromResidual<Self::Residual> {
    type Output;
    type Residual;
    fn from_output(output: Self::Output) -> Self;
    fn branch(self) -> ControlFlow<Self::Residual, Self::Output>;
}
```

For an operand of type `A` and an enclosing return type `R`, `?` requires
`A: Try` and `R: FromResidual<A::Residual>`. Its expression type is `A::Output`.
These checks apply even when the compiler lowers `?` directly. Only the checked
Core [Option and Result](#option-and-result) pairs above qualify, by declaration
identity and associated types, not by variant names or matching storage layouts.

Direct propagation calls neither `Try::branch` nor `FromResidual::from_residual`.
It allocates no intermediate `ControlFlow` or residual. The omitted calls add no
frames, debugger steps or cancellation polls. Operand evaluation,
any required `From` call and construction of a new target value retain their
ordinary effects, allocation and execution checks. Calls follow the usual
[reload rules](module-activation.md#live-installations-and-call-selection).

For all other cases, including `ControlFlow`, a custom `Try` or a custom return
type accepting a Core residual, `?` evaluates the operand once and calls the
selected `Try::branch` once. `Continue` yields its payload. Only `Break` calls
`FromResidual::from_residual` once and returns its result from the nearest
function or closure. Explicit protocol calls remain ordinary calls even on
Core types; they return their declared values without causing an early return.

| Carrier | Output | Residual | Standard return carrier |
| --- | --- | --- | --- |
| `Option<T>` | `T` | `Option<!>` | `Option<U>` |
| `Result<T, E>` | `T` | `Result<!, E>` | `Result<U, F>` where `F: From<E>` |
| `ControlFlow<B, C>` | `C` | `ControlFlow<B, !>` | `ControlFlow<B, D>` |

The [never type `!`](syntax.md#never-type) rules out the continuing variant.
The outer carrier still identifies which protocol stopped.

Local source structs/enums and registered native nominal types can implement the
same traits under the existing ownership, coherence and associated-output rules.
Distinct residual types prevent automatic cross-carrier conversion. Explicit custom
FromResidual implementations may accept another residual. Generic functions use
bounds such as `A: Try` and `R: FromResidual<A::Residual>`; an Output constraint
or return annotation is required when inference otherwise has no unique type.
Dynamic interface propagation, generic defaults, try blocks and conversion-chain
search are outside the implemented contract. Missing bounds and incompatible
carriers produce bound diagnostics before execution.

See [try-protocols.kgr](../../examples/syntax/try-protocols.kgr) for a custom
carrier, generic propagation and ControlFlow.

They support:

- construction through variants
- pattern matching
- type checking as ordinary generic enums
- reflection metadata through declared reflection metadata

They are not magic control-flow constructs.

## Primitive operations and formatting

Checked numeric operations, comparisons, bitwise operators and explicit numeric
casts follow [value semantics](value-semantics.md). No implicit numeric conversion
is introduced. Repetition evaluates its element and count once, from left to right,
even for an empty result. Repeated references preserve object identity.

String is an immutable value. Ordinary cooked strings support
[identifier-only interpolation](syntax.md#interpolated-strings): `{name}` selects
Display and `{name:?}` selects Debug through checked formatting contracts.
Static layout uses Display text. Numeric options select Number, Radix or Real
through ordinary Core calls with constant arguments. Each
occurrence reads then formats its value before the next name is read, including
repeated names and statics with lazy initialization. Primitive formatting is
language-supplied: explicit `Debug` and `Display` impls for primitive types are
rejected during checking. Callbacks preserve normal effects and failure behavior.
`Debug` is explicit and contagious, matching `PartialEq`: primitive values use
language-supplied formatting; tuples and the five Core enums (`Option`,
`Result`, `Ordering`, `Bound`, `ControlFlow`) compose member `Debug`
implementations conditionally when all members implement `Debug`; fixed arrays
`[T]` and standard collections implement `Debug` conditionally on their element
and key/value types; user structs and enums, `host` handles, `native` objects,
closures and interface values have no automatic opaque fallback and require an
explicit or derived `Debug` implementation. An explicit implementation on a
Core enum takes precedence over member composition. Diagnostic text for
aggregates is unsuitable as a persistent encoding.
Raw strings never interpolate; both cooked and raw strings support the
[multiline literal rules](syntax.md#string-literals).
`String + String` uses `Add<String>`. Both operands evaluate once in source
order and the flat concatenation checks their combined byte length before allocating.
Concatenation performs no implicit formatting. Prefer a single builder
when appending many pieces to avoid copying a growing prefix.

[`alloc::string`](../../library/core/alloc/string.kgr) owns the type, its `Default`
impl and the text API. Script composes closed text operations for splitting,
replacement, repetition and UTF-8 conversion without depending on Std. `std::string`
re-exports the canonical `String` type.

- `len`, `find`, `rfind` and the slice endpoints use UTF-8 byte offsets (`u64`).
  `slice(start, end)` copies the half-open byte range; reversed, out-of-range
  or non-boundary endpoints trap with `IndexOutOfBounds`. `get_slice` returns
  `None` for the same invalid inputs. `is_char_boundary` includes the end and
  rejects offsets past it. `char_count` counts Unicode scalars, not bytes or graphemes.
- `find`/`rfind` select the first/last literal match, including overlapping
  candidates. `split_once`/`rsplit_once` return the prefix and suffix of that
  match without the separator. Empty matches are available at every scalar
  boundary: the first is at zero, the last at `len()`. `replace`/`replacen`
  consume non-overlapping matches from left to right; `replacen` stops after
  the requested count. `strip_prefix`/`strip_suffix` return `None` on mismatch.
- `trim`, `trim_start` and `trim_end` use Unicode whitespace. Unicode casing
  uses default, locale-independent mappings (including contextual lowercase
  sigma) and may expand a scalar; ASCII casing leaves non-ASCII bytes intact.
  `repeat` checks the byte length product and does not wrap on overflow.
- `String::from_char` encodes one scalar. `String::from_utf8([u8])` copies valid
  input, or returns `Utf8Error` with `valid_up_to()` and an optional invalid
  sequence length (`None` for a truncated sequence). Cancellation, quota
  failure and allocation failure remain Runtime faults, not UTF-8 errors.

Output and logging use ordinary declarations and installed Native bindings.
There is no fallback for alternate spellings or for [script reflection](reflection.md#optional-script-reflection).
A same-named user function is an ordinary call; a non-callable local is a
call-target error.

### Derived Debug

**[Built-in derive](syntax.md#built-in-derive).**
`#[derive(Debug)]` generates an implementation in the declaring module under
the same [coherence and obligation rules](traits.md#derived-implementations) as
`PartialEq`, `Eq` and `Hash`. Every declared field and variant payload must
satisfy `Debug`; unsatisfied bounds fail at compile time with no automatic
opaque fallback. A trap in a selected method never retries with another method.
Display is unchanged.

The result uses the declared type name, variant name where present and
labels for named fields. Examples include `Empty {}`,
`PlayerKey { server: 2, id: 7 }`, `Event::Idle`, `Event::Move(2, 7)` and
`Event::Hit { id: 7 }`. This exposes private fields too. Use a handwritten
method to redact them.

Read and format each direct member of the struct, tuple or active variant once
in declaration order, using its selected `Debug` implementation verbatim.
Recursive or cyclic values follow ordinary call depth and cancellation rules
without cycle detection. A trap preserves earlier effects and skips later
members. Each primitive formatting operation retains its
[own limits](bytecode/instructions.md). Joining the parts uses the usual
checked `u32` string length and cancellation rules, so the total may exceed
the 1 MiB limit on an individual primitive formatting operation.

### Explicit String traversal

String traversal uses explicit lazy `Iterator`/`Iterable` cursors:

| Method | Item | Meaning |
| --- | --- | --- |
| `text.chars()` | `char` | Unicode scalars in source order |
| `text.char_indices()` | `(u64, char)` | UTF-8 byte offset and scalar |
| `text.bytes()` | `u8` | UTF-8 encoded bytes in order |
| `text.lines()` | `String` | Lines delimited by LF or CRLF; the final terminator adds no empty item |
| `text.split(sep)` | `String` | Fields separated by a literal substring, including empty fields |
| `text.splitn(limit, sep)` | `String` | At most `limit: u64` fields; zero yields none, one returns the entire input, and the last allowed field keeps the unsplit remainder |
| `text.split_whitespace()` | `String` | Nonempty fields separated by Unicode whitespace |

`"|é||🙂|".split("|")` yields `""`, `"é"`, `""`, `"🙂"`, `""`. An empty
separator splits at every scalar boundary, so `"é".split("")` yields `""`,
`"é"`, `""`, and `"".split("")` yields two empty fields. Empty input with a
nonempty separator yields one empty field. `lines` and `split_whitespace`
yield no items on empty input. A lone CR is not a `lines` delimiter.

`text.to_utf8()` copies the encoded bytes into a fresh `[u8]` without a
terminator. `text.eq_ignore_ascii_case(other)` compares the bytes after folding
only ASCII letters. All non-ASCII bytes must match exactly.

For `"aé🙂"`, chars yields `'a'`, `'é'`, `'🙂'`; char_indices yields
`(0, 'a')`, `(1, 'é')`, `(3, '🙂')`; bytes yields seven bytes. A Unicode scalar
is not a grapheme cluster: a base letter and a combining mark remain separate
items. `text.chars().count()` counts scalars, while len, find and slice retain
the byte-based contracts above. String does not implement implicit iteration:
`for item in text` and integer String indexing are rejected. Select a traversal
method explicitly; its cursor supports the existing adapters and terminals.

Each cursor is a Script struct. Construction retains the immutable source
without pulling an item or building an intermediate list. Copies of one cursor share progress; each traversal method
call creates independent progress. Exhausted cursors return `None`. A retained
cursor keeps its source and separator alive across GC and async suspension
without retaining a Rust string borrow. Each `next()` prepares a rooted result
and completes its fallible checks before committing cursor progress and
returning to its caller. A pre-commit failure leaves the item available for
retry through any alias. A later adapter or caller failure does not undo
completed consumption; the ordinary [adapter rules](#iteration-protocols) apply.

### `StringBuilder`

`alloc::string::StringBuilder` is a shared Script struct with a private `[u8]`
and a logical byte length. Copies refer to the same builder. `new` and
`with_capacity` create an empty builder; capacity and
`len()` are in UTF-8 bytes. `push_str` and `push_char` append valid text, and
`clear` resets the length while keeping capacity for reuse. `to_string` returns
an independent immutable snapshot. No escaping byte slice or UTF-8 borrow is
exposed.

The heap charges the packed byte capacity, including both the old and new
buffers during growth and the builder and flat String during materialization.
The builder copies the initialized prefix during growth. Append validates
the source byte boundaries and destination extent before writing the tail.
The new storage and length become visible only after the completed copy.
Bulk append does not expose a partial UTF-8 tail if a pre-commit check fails.

## Numeric scalar methods

`core::num` owns ordinary inherent integer policies and float utilities; calling
them on primitive values requires no trait import. Extended float math belongs
to the optional `std::math::FloatMath` trait, not parallel free functions or
compatibility aliases. There is no generic `Float` foundation trait. Operands
match their declared width and signedness exactly, without implicit conversion.
Receiver and arguments are evaluated once, left to right. The
[value-semantics contract](value-semantics.md#explicit-integer-arithmetic) owns
arithmetic outcomes, float edge cases, traps and precision.

### Integer inventory

For `T` in `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`, the following
are instance methods. `wrapping_add_signed` is installed only on the four
unsigned types.

| Methods | Explicit arguments | Result |
| --- | --- | --- |
| `min`, `max` | `other: T` | `T` |
| `clamp` | `min: T`, `max: T` | `T`, inclusive bounds |
| `abs` (signed only) | none | `T`, script negation policy |
| `checked_abs` (signed only) | none | `Option<T>` |
| `wrapping_add`, `wrapping_sub`, `wrapping_mul` | `rhs: T` | `T`, modulo 2^width |
| `checked_add`, `checked_sub`, `checked_mul`, `checked_div`, `checked_rem` | `rhs: T` | `Option<T>` |
| `overflowing_add`, `overflowing_sub`, `overflowing_mul` | `rhs: T` | `(T, bool)`, wrapped result and arithmetic overflow flag |
| `saturating_add`, `saturating_sub`, `saturating_mul` | `rhs: T` | `T`, saturated to its range |
| `checked_pow` | `exponent: u32` | `Option<T>` |
| `wrapping_pow`, `saturating_pow` | `exponent: u32` | `T` |
| `rotate_left`, `rotate_right` | `count: u32` | `T`, count modulo bit width |
| `count_ones`, `leading_zeros`, `trailing_zeros` | None | `u32` count in the receiver's fixed-width bit pattern; both zero runs on zero equal the width |
| `wrapping_add_signed` (unsigned only) | `rhs: i8/i16/i32/i64` for receiver `u8/u16/u32/u64`, respectively | Unsigned receiver type |

Ordinary operators follow the [script policy](value-semantics.md#explicit-integer-arithmetic).
Checked division/remainder return `None` for zero divisors and signed MIN / -1 or
MIN % -1. All three integer powers return 1 for exponent zero; their policies
are defined in [value semantics](value-semantics.md#explicit-integer-arithmetic).
`std::math::gcd(left: i64, right: i64) -> u64` and `lcm` with the same signature
compute on operand magnitudes. Both reject `i64::MIN` before handling zero;
`gcd(0, 0)` is zero, and `lcm` is zero for either zero operand. An LCM above
`u64::MAX` fails. These failures are `HostCallFailure`, not `ScriptTrap`.

### Float inventory

For `F` in `f32`, `f64`, `core::num` supplies **15 utility names at each of two
widths**, for 30 bindings. These are instance methods except the explicitly
static `from_bits` associated functions.

| Methods | Explicit arguments | Result |
| --- | --- | --- |
| `abs`, `sqrt`, `floor`, `ceil`, `round`, `trunc`, `fract` | None | `F` |
| `min`, `max` | `other: F` | `F` |
| `clamp` | `min: F`, `max: F` | `F` |
| `is_nan`, `is_infinite`, `is_finite` | None | `bool` |
| `to_bits` | None | `u32` on `f32`; `u64` on `f64` |
| Static `f32::from_bits`, `f64::from_bits` | `bits: u32`, `bits: u64`, respectively | `f32`, `f64`, respectively |

`std::math::FloatMath` supplies the following extension methods at both widths.
With Std selected, use the `std::prelude` re-export or explicitly write
`use std::math::FloatMath;` to call methods such as `x.sin()`. These methods are
not inherent on the primitive types.

| Methods | Explicit arguments | Result |
| --- | --- | --- |
| `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `exp`, `ln` | None | `F` |
| `atan2` | `other: F` (x; receiver is y) | `F` |
| `powf` | `exponent: F` | `F` |
| `powi` | `exponent: i32` at both widths | `F` |
| `log2`, `log10`, `exp2`, `exp_m1`, `ln_1p`, `cbrt` | None | `F` |
| `log` | `base: F` | `F` |
| `hypot` | `other: F` | `F` |
| `sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh` | None | `F` |
| `signum`, `to_radians`, `to_degrees` | None | `F` |
| `lerp` | `target: F`, `t: F` | `F` |
| `inv_lerp` | `target: F`, `value: F` | `(value - self) / (target - self)` |
| `remap` | `from: F`, `to: F`, `out_min: F`, `out_max: F` | Interpolate the output endpoints at `from.inv_lerp(to, self)` without clamping |
| `smoothstep` | `low: F`, `high: F` | Clamp `low.inv_lerp(high, self)` to `[0, 1]`, then evaluate `t*t*(3-2*t)` |
| `move_towards` | `target: F`, `max_delta: F` | Move by at most the nonnegative delta without overshooting; negative or NaN delta traps |
| `approx_eq` | `other: F`, `abs: F`, `rel: F` | `bool`, using the [approximate assertion rule](failure-semantics.md#explicit-script-failures) |

The modules `std::math::f32` and `std::math::f64` each declare scalar constants
`PI`, `TAU`, `E`, `FRAC_PI_2`, `FRAC_PI_4`, `SQRT_2`, `LN_2` and `LN_10`.

See [floating-point semantics](value-semantics.md#floating-point-utilities-and-math)
for NaN-ignoring min/max, permitted equal-zero sign variation, clamp-bound
`ScriptTrap`, exact bit transport, power guards and the correctly rounded sqrt
versus unspecified extended-math precision boundary. Native associated constants
and compile-time evaluation of these native calls are not implemented.

## Durations

`std::time::Duration` is a two-field value struct with nonnegative `u64`
seconds and a `u32` fraction in nanoseconds. `new(seconds, nanos)` returns
`Err(TimeError::InvalidNanos)` for `nanos >= 1_000_000_000`, otherwise
`Ok(duration)`. `from_secs(n)` and `from_millis(n)` are total for `u64`.
`as_secs()` returns whole seconds; `subsec_nanos()` returns the remainder.
Equality compares both components. `checked_add` and `checked_sub` normalize
carry or borrow and return `None` on seconds overflow or a negative result.
No clock, timer or Host capability is involved.

## Deterministic random streams

`std::random::Rng::from_seed(seed: u64) -> Rng` creates an independent stream;
receiver aliases share its state. [Script](../../library/std/std/random.kgr)
owns the four `u64` fields, sampling and shuffle. The closed Native `range_span`
checks signed bounds and returns their unsigned distance. The stream expands the seed to four words
with [SplitMix64](https://prng.di.unimi.it/splitmix64.c) and draws words with
[Xoshiro256++](https://prng.di.unimi.it/xoshiro256plusplus.c). No implicit entropy
is used. These generators are not cryptographic.

| Method on `Rng` | Result |
| --- | --- |
| `next_u64()` | One word |
| `next_u32()` | The high 32 bits of one word |
| `next_f32()` | The high 24 bits of one word scaled by `2^-24`, in `[0, 1)` |
| `range_u64(min: u64, max: u64)` | An unbiased `u64` in `[min, max)` |
| `choose<T>(values: Vec<T>)` | `None` without drawing on empty input, otherwise `Some` at one uniformly sampled index |
| `next_f64()` | The high 53 bits of one word scaled by `2^-53`, in `[0, 1)` |
| `next_bool()` | Whether bit 63 of one word is set |
| `range_i64(min: i64, max: i64)` | An unbiased `i64` in `[min, max)` |

Invalid bounds (`min >= max`) fail with `HostCallFailure` without consuming a
word. For a positive unsigned bound `n`, the sampler discards words below
`n.wrapping_neg() % n` and returns the first accepted word modulo `n`.
`range_i64` uses the full unsigned span, then adds the offset to `min` without
narrowing the offset to `i64`. Each sample commits the stream only once,
including any rejected draws. Cancellation observed during a retry leaves the
stream unchanged; a request alone does not undo an accepted draw.

`std::random::choose_weighted<T>(rng: Rng, entries: [(T, u64)]) -> Option<T>`
uses integer weights in encounter order, without modifying the array. Empty
input and a zero total return `None`. A sum above `u64::MAX` raises
`ScriptPanic` with `weight sum overflow` even when overflow checks are off.
None of these cases draws a word. Otherwise sample once below the total,
even for one positive weight. Return `Some` of the first item whose cumulative
weight strictly exceeds the sample. Zero weights cannot win. Cancellation
during summation or rejection leaves the stream untouched; after acceptance,
selection or result-construction failure does not undo the draw.

`std::random::shuffle<T>(rng: Rng, values: Vec<T>)` returns unit and runs
Fisher–Yates in place. Each step samples below the unsigned remaining length,
then swaps that index with the last index of the remaining prefix. Lengths zero
and one use no draws. Cancellation does not roll back committed draws or swaps;
a draw can commit without its subsequent swap, but no partial swap can lose or
duplicate an element.

## Ordering protocols

`Ordering` (also `core::cmp::Ordering`) has unit variants `Less`, `Equal`, `Greater`.
Type aliases (`use core::cmp::Ordering as Order`) and variant imports
(`use core::cmp::Ordering::*`) work in constructors and patterns.
`PartialOrd: PartialEq` declares `partial_cmp(self, other: Self) -> Option<Ordering>`.
`Ord: Eq + PartialOrd` declares `cmp(self, other: Self) -> Ordering`.
Comparison operators select PartialOrd; None makes each of `<`, `<=`, `>` and `>=`
false. Implementations must agree with equality and with each other. Primitive
integers, bool, char, unit, String and Ordering supply both; floats only PartialOrd.
There is no automatic Struct, Tuple or user-enum ordering. Custom Struct/enum
implementations use static calls and the ordinary failure/effect boundary.
See [ordering.kgr](../../examples/syntax/ordering.kgr).


## Arithmetic operator protocols

`core::ops::{Add, Sub, Mul, Div, Rem}` are explicitly imported traits with one explicit RHS
parameter and an associated `Output`. For example, `Add` declares
`fn add(self, rhs: Rhs) -> Self::Output`. Operator expressions and method calls
select the same applied implementation. Multiple applications of the same protocol
are selected by the RHS type; unrelated same-named traits remain ambiguous.
Different operand/result types are allowed;
no implicit numeric conversion or RHS default type parameter is introduced.
Matching builtin numeric types use their ordinary numeric instructions. User
Struct/enum implementations run ordinary methods; their effects are not rolled
back on failure. These traits do not enable compound-assignment overloads.
See [operators.kgr](../../examples/syntax/operators.kgr).

`core::ops::{Neg, Not}` declare `type Output` and `fn neg(self) -> Self::Output`
(respectively `not`). They control unary `-` and `!`; signed builtin numeric
negation and bool negation keep direct instructions. Integer Not complements
all bits of the declared width. Custom outputs may differ
from the receiver. `&&`/`||` remain bool-only short-circuit operators.


## Indexing protocols

[Core](../../library/core/core/ops.kgr) declares two traits, also re-exported by
[`std::ops`](../../library/std/std/ops.kgr):

```text
pub trait Index<Key> {
    type Output;
    fn index(self, key: Key) -> Self::Output;
}

pub trait IndexSet<Key, Value>: Index<Key, Output = Value> {
    fn index_set(self, key: Key, value: Value);
}
```

A protocol subscript `container[key]` reads a value, not a writable reference.
Replacing it requires
[the matching `IndexSet` implementation](traits.md#indexed-replacement).
Plain `=` calls the setter without reading the old value. Compound assignment
reads after the RHS and calls the setter only if computation succeeds.
An `Index` getter alone suffices for `container[key].field = value` when it
returns a shared object with a writable field. The object is captured before
the RHS and is not written back. A value struct result is a snapshot; updating
a tuple component requires replacing the enclosing tuple. See
[assignment order](value-semantics.md#evaluation-and-assignment) and the
[shared object example](../../examples/syntax/index.kgr).

For [arrays](collection-access.md#shared-interface-surface), builtin `u64`
access takes priority for writes and for reads of concrete elements other
than `!`. Other keys require a matching protocol; there is no implicit
integer conversion. Tuple positions remain constant selectors. String supplies
neither protocol. For recoverable lookup use an `Option`-returning method such
as `get` where available.

These operator/ordering traits use the standard protocol identities described in
[traits](traits.md#standard-protocol-identities). The [package orphan rule](traits.md#coherence-guidance)
applies; locality does not waive protocol-specific receiver, signature or interface compatibility checks.

## Conversion protocols

`core::convert::From<S>` is the language-recognized infallible conversion trait, with
`fn from(value: S) -> Self`. It supports explicit user-defined infallible conversions
and Result error propagation. Identity conversion preserves the same value or object
identity. Distinct error conversion runs once on Err, never on Ok, and cannot search
a chain of intermediate conversions. Conversion traps retain completed effects.

`TryFrom<S>` declares `type Error` and `fn try_from(value: S) -> Result<Self, Self::Error>`.
The forward impl’s receiver is the destination and its trait argument is the source.
The [package orphan rule](traits.md#coherence-guidance) checks them in that order;
a conversion designation does not confer ownership. A [Host conversion](host-interop.md#host-conversions)
uses the same type checking and method selection. An explicit `From` impl cannot overlap the built-in
identity conversion.
`core::convert` supplies the reverse methods as ordinary conditional Script impls:

| Method on `S` | Required bound | Body result |
| --- | --- | --- |
| `Into<D>::into(self)` | `D: From<S>` | `<D as From<S>>::from(self)` |
| `TryInto<D>::try_into(self)` | `D: TryFrom<S>` | `<D as TryFrom<S>>::try_from(self)` with `Error = <D as TryFrom<S>>::Error` |

For example, `val count: Count = read(input).into();` selects `Into<Count>`
when `Count: From<Input>`. It evaluates `read(input)` once and passes that value
to `Count::from` once. The fallible method returns the forward `Ok` or `Err`
unchanged. Only the library may supply these two canonical impls; an unrelated
trait named `Into` or `TryInto` has no such restriction.

`FromStr` declares `type Err` and `fn from_str(text: String) -> Result<Self, Self::Err>`.
`text.parse::<T>()` calls `T::from_str(text)` once and returns the same
`Result<T, T::Err>`. The destination can also come from the expected result
type. Static and qualified calls use ordinary checked trait selection,
including generic receivers.

The runtime foundation implements FromStr for numeric scalars and bool, without
trimming input; errors use ParseError. Scalar TryFrom uses the existing checked
numeric conversion rules with `!` for lossless cases and `TryFromIntError`
for narrowing integer cases. Optional helper methods are not required. Numeric
`as` conversions retain their language rules.

## Range values and bounds

`core::ops` declares these public Script `value struct` types. `std::ops`
re-exports the same definitions. Each listed field is `pub val` of type `T`,
in declaration order. The last two columns give the `Bound<T>` results of
`RangeBounds<T>` for the constructed value.

| Expression | Type | Fields | `start_bound(self)` | `end_bound(self)` |
| --- | --- | --- | --- | --- |
| `a..b` | `Range<T>` | `start`, `end` | `Included(a)` | `Excluded(b)` |
| `a..=b` | `RangeInclusive<T>` | `start`, `end` | `Included(a)` | `Included(b)` |
| `a..` | `RangeFrom<T>` | `start` | `Included(a)` | `Unbounded` |
| `..b` | `RangeTo<T>` | `end` | `Unbounded` | `Excluded(b)` |
| `..=b` | `RangeToInclusive<T>` | `end` | `Unbounded` | `Included(b)` |
| `..` | `RangeFull` | none | `Unbounded` | `Unbounded` |

Both Script methods return `Bound<T>` by value. For example, `end_bound()`
constructs `Excluded(self.end)` for `Range<T>` and `Included(self.end)` for
`RangeInclusive<T>`. Neither method advances a cursor. `RangeBounds<T>`
implies neither ordering nor iteration. `RangeFull` implements it for every
`T`. An applied interface or explicit context must determine `T`; with only
`RangeBounds` in scope, `val b = (..).end_bound();` has no default endpoint
type and is rejected.

```text
use core::ops::{Bound, RangeBounds};

fn upper<R: RangeBounds<u64>>(r: R) -> Bound<u64> { r.end_bound() }
fn lower(r: RangeBounds<char>) -> Bound<char> { r.start_bound() }

fn example() -> (Bound<u64>, Bound<char>, Bound<char>) {
    // Generic bound, applied interface and reversed character bounds.
    (upper(..), lower(..), lower('z'..'a'))  // (Unbounded, Unbounded, Included('z'))
}
```

Of the six types, only `Range<T>` and `RangeInclusive<T>` implement Core
`Iterable`, with the private `RangeStep` bound on `T`: `i8`, `i16`, `i32`, `i64`,
`u8`, `u16`, `u32`, `u64`. The item type is `T`. Each explicit `iter()` constructs a
fresh `core::ops::RangeCursor<T>` directly with `current: Some(self.start)`
and `end: self.end_bound()`. Both starts are included; only the upper bound
policy differs. The cursor is a public ordinary mutable Script object with
private state. Its own `iter()` returns `self`, so aliases share progress.

```text
use core::iter::{Iterable, Iterator};

val span = 254u8..=255u8;
val first = span.iter();
val alias = first.iter();
val second = span.iter();
first.next();   // Some(254u8)
alias.next();   // Some(255u8)
first.next();   // None
second.next();  // Some(254u8)
```

For a checked `for`, use integer traversal exactly when the statically
selected iterable type after concrete substitution is one of these two
Core types with one of the eight builtin integer arguments above. Evaluate
the entire expression once, including conversions and any struct update
base, then snapshot `start` and `end`. Visit consecutive values in ascending
order at that width, including the start and including the end only for
`RangeInclusive`. Reassigning the source variable cannot change this traversal.
Each iteration binds its own item. Normal completion and `continue` advance
after the body. `break` exits immediately. The loop result is `()`.

A reversed range yields nothing. `n..n` is empty and `n..=n` yields one item.
An included maximum is yielded once without computing its successor, even
on `continue` with checked overflow. For example, `for x in span { }` above
visits 254 and 255 without an implicit Script call or cursor allocation.
[Cancellation](execution.md#opt-in-execution-cancellation) follows actual
calls and taken back edges. There are no implicit open or pull polls.

Explicit `iter()` and `next()`, interface values, adapters, other step types
and other iterables use the [ordinary protocol](#iteration-protocols).
A handwritten cursor loop can allocate a `RangeCursor` against the ordinary
heap quota. Both `for x in 1.. { }` and `for x in 1.0..2.0 { }` fail for
lack of `Iterable` even though the range values themselves are valid.

## Iteration protocols

FromIterator<T>, Sum<T> and Product<T> are core contracts. Their static methods
`from_iter`, `sum` and `product` each take `I: Iterable<Item = T>` and return Self.
A Script destination can implement any of these contracts without stdlib. The
[numeric Script reductions](../../library/core/core/num.kgr) call the selected
`Iterable::iter` once and `Iterator::next` until the first `None`. They add or
multiply in encounter order at the declared scalar width. Empty sums return
zero and empty products return one. Integer operations follow the script policy. Floating operations
retain their ordinary rounding and exceptional values. Completed iterator
effects survive failure. Std supplies `FromIterator` for Vec, VecDeque, BinaryHeap, HashSet,
HashMap, OrderedSet and IndexMap.

The standard prelude re-exports `core::iter::{Iterator, Iterable, IteratorExt}`:

```kagari
trait Iterator {
    type Item;
    fn next(self) -> Option<Self::Item>;
}
trait Iterable {
    type Item;
    type Iter: Iterator<Item = Self::Item>;
    fn iter(self) -> Self::Iter;
}
```

A bound such as `C: Iterable<Item = i32>` leaves the cursor type
`C::Iter` available for substitution. Its `next` yields `Option<i32>`.
Conversely, `C: Iterable<Iter = I>` with `I: Iterator` gives
`C::Item = I::Item` through the [declared equality](traits.md#ordinary-associated-types).
An interface value must bind both outputs, including through every parent.
For example, `Iterable<Item = i32, Iter = core::array::ArrayCursor<i32>>`
selects `iter` dynamically and returns the concrete array cursor.
An implementation may instead declare `type Iter = Iterator<Item = i32>;`
to erase the cursor explicitly. Each selection needs its own evidence.

`Iterator` owns `next` and the overridable defaults `count`, `find`, `any`,
`all` and `for_each`. The blanket extension `IteratorExt` supplies every
adapter below and the remaining consumers. An `Iterator` implementation cannot override these extensions.
Without the standard prelude, import `core::iter::IteratorExt` to use them.
For a container use `values.iter().map(f)`. Cursors, including an
`Iterator` interface value, can call `map(f)` directly.

In the table `I` is the receiver's static cursor type and `T = I::Item`.

| Method | Result |
| --- | --- |
| `map<U>(fn(T) -> U)` | `MapIterator<I, U>` |
| `filter(fn(T) -> bool)` | `FilterIterator<I>` |
| `filter_map<U>(fn(T) -> Option<U>)` | `FilterMapIterator<I, U>` |
| `take(u64)` / `skip(u64)` | `TakeIterator<I>` / `SkipIterator<I>` |
| `take_while(fn(T) -> bool)` / `skip_while(fn(T) -> bool)` | `TakeWhileIterator<I>` / `SkipWhileIterator<I>` |
| `flatten()` where `T: Iterable` | `FlattenIterator<I, T>` |
| `flat_map<R: Iterable>(fn(T) -> R)` | `FlattenIterator<MapIterator<I, R>, R>` |
| `enumerate()` | `EnumerateIterator<I>`, Item = `(u64, T)` |
| `zip<R: Iterable>(R)` | `ZipIterator<I, R::Iter>`, Item = `(T, R::Item)` |
| `chain<R: Iterable<Item = T>>(R)` | `ChainIterator<I, R::Iter>` |
| `collect<C: FromIterator<T>>()` | C |
| `join(separator: String)` where `T = String` | String |
| `fold<A>(A, fn(A, T) -> A)` | A |
| `sum<S: Sum<T>>()` / `product<P: Product<T>>()` | S / P |
| `nth(u64)` / `last()` / `reduce(fn(T, T) -> T)` | Option<T> |
| `position(fn(T) -> bool)` | Option<u64> |
| `min()` / `max()` where `T: Ord` | Option<T> |
| `min_by(fn(T, T) -> Ordering)` / `max_by(fn(T, T) -> Ordering)` | Option<T> |
| `min_by_key<K: Ord>(fn(T) -> K)` / `max_by_key<K: Ord>(fn(T) -> K)` | Option<T> |
| `try_fold<A, E>(A, fn(A, T) -> Result<A, E>)` | Result<A, E> |
| `try_for_each<E>(fn(T) -> Result<(), E>)` | Result<(), E> |
| `count()` | u64 |
| `find(fn(T) -> bool)` | Option<T> |
| `any(fn(T) -> bool)` / `all(fn(T) -> bool)` | bool |
| `for_each(fn(T) -> ())` | () |

`join` concatenates the remaining strings in order, inserting the separator
only between adjacent items. Empty input yields the empty string.

With Collections selected, `std::collections::CollectExt` adds three static
consumers to the prelude. `partition(predicate)` calls the predicate once per
item and returns `(Vec<T>, Vec<T>)` in stable order, true items first.
`unzip()` separates `(A, B)` pairs into `(Vec<A>, Vec<B>)` in input order.
For `Result<A, E>` items, `try_collect()` returns `Ok(Vec<A>)` at exhaustion
or propagates the first `Err` without pulling another item. All four consumers
start at the current cursor position; failure does not undo successful pulls.

The adapters in [core::iter](../../library/core/core/iter.kgr) are shared Script
objects. Each stores its upstream cursor as `I`. Zip and Chain store
the second cursor independently as `R::Iter`. For example, a map on a
filtered `VecIter<i32>` can return
`MapIterator<FilterIterator<VecIter<i32>>, i32>`. A map on an erased
cursor retains the supplied interface. Callbacks retain their declared
function types. Construction never calls `next` or invokes an element callback.
`left.iter().zip(right)` evaluates `left.iter()` before `right`, then obtains
the right cursor once. `chain` follows the same construction order. Copies
share source progress and adapter state. An item stays consumed if its callback
fails. Filter and filter_map skip rejected items in source order. They do not
fuse a resumable source after None. Skip discards only its initial allowance;
take(0) never advances its source and a consumed take allowance remains exhausted.
Enumerate starts at zero. Count, enumerate and structural revisions trap
on u64 exhaustion in both profiles. The diverging Core operation
`core::iter::fail_overflow() -> !` reports an integer overflow script trap.
An iterator item pulled before exhaustion stays consumed. Take/skip allowances
remain u64 logical counts, not machine allocation sizes: a large allowance is
valid even when it exceeds the host's addressable storage.

Take-while consumes the first rejected item, then stops permanently.
Skip-while yields that item and never calls the predicate again. A source
None ends only the current pull. Flatten obtains an inner cursor on demand,
discards it at its first None, and then advances the outer cursor. Flat-map
is map followed by flatten. Neither collects intermediate items.

All consumers stop at the first None. Positions and nth are zero-based
relative to the current cursor. Position traps if advancing past a rejected
item overflows u64. A hit, selected index or first Err consumes that item
without an extra pull. Fallible consumers pass through the first error.
Reduce seeds the fold with the first item. It returns None for empty input,
as do last and all extrema. Extrema keep the first tied item. Key selectors
run once for each visited item in order.

Zip obtains and advances left before right. A left None prevents a right pull;
a right None leaves the already-pulled left item consumed. Zip does not rewind or
latch exhaustion. Chain switches permanently to its second cursor after the
first left None; it does not fuse the second cursor.

The defaults `count`, `find`, `any`, `all`, `for_each` and `fold` call `next`
directly and stop at the first `None`. Find, any and all short-circuit without an
extra pull. Empty find returns None, any returns false, all returns true, count
returns zero, for_each returns unit and fold returns its initial value. Count
uses checked u64 addition. `collect`, `sum` and `product` give the destination an iterable
whose `iter()` returns the supplied cursor of type `I` unchanged. Even
if the destination requests two traversals, the second resumes after the
first. The cursor's own `Iterable` implementation, if any, is never called.
Destination context or explicit method type arguments must determine
the result type. For example, the
[script-only collection consumer](../../crates/kagari/tests/fixtures/embedding/installation/bag-consumer.kgr)
selects `Bag` with `val collected: Bag = bag.iter().map(|x| x * 2).collect();`.

`for pattern in expression` requires the source to satisfy `Iterable` and
evaluates the expression once. Except for [concrete integer traversal](#range-values-and-bounds),
it calls `iter` once and repeatedly calls `next` on
the returned cursor. `Some` supplies the next item and `None` ends the loop.
Continue proceeds to the next call. Break and return perform normal
resource cleanup. A custom cursor's `next` is an ordinary call, with the same
cancellation, GC roots, trap behavior and current implementation selection as
other ordinary methods.

A concrete `Iterator` does not implicitly satisfy `Iterable`, and neither does a
generic `I: Iterator` bound. A custom cursor can implement both traits explicitly;
normal same-trait overlap rules still apply. Core supplies explicit `Iterable`
implementations for the concrete adapters and for the applied interface
`Iterator<Item = T>`. Each has `Iter = Self` and returns the same cursor,
including the existing box for the interface. Copies share progress.

Core arrays return `core::array::ArrayCursor<T>`, a public cursor with private
state. Calling
`iter` on a [bounded integer range](#range-values-and-bounds) returns `RangeCursor<T>`.
String does not implement `Iterable`; its
[explicit traversal methods](#explicit-string-traversal) return cursors. Optional Std
collections and their concrete cursors implement `Iterable`. Each library
cursor's `iter()` retains its position. Each collection conversion creates
an independent cursor. The [six Std interfaces](collection-access.md#shared-interface-surface)
use an explicit erased traversal method.

Collection iteration retains the source and reads each slot on demand, without
copying all items. Contained objects retain their identity. Copying a cursor shares
its position; converting a collection again creates independent progress.
A custom iterator owns its state and consistency rules; no automatic clone,
reset, exact-length or fused-iterator promise is imposed on its implementation.

Cursors over resizable Std collections record their source's structural revision. Structural
edits through any alias commit normally and invalidate existing cursors; the next
source read traps before yielding an item or reporting exhaustion. This includes
resuming after a loop break, callback, root call or async suspension. Revision
checks are deterministic within the isolate, not a cross-thread synchronization
mechanism. Length/key-set changes and sequence reordering invalidate cursors;
element replacement, replacing an existing Map value and inserting an already
present Set member do not. No-op removals do not invalidate a cursor.

Creating or retaining a cursor never blocks collection writes. Cursor lifetime
needs no close call or GC-triggered release. Adapters check sources only when
pulling them: take at its limit returns None without reading its source, and zip
with an exhausted left side does not read the right side. Short-circuit terminals
and break perform no extra reads. Already completed callback effects and writes
survive a later invalidation error; yielded values remain ordinary values.

```text
val values = Vec::from([1, 2]);
val cursor = values.iter();
values.set(0, 10);   // Replacement is visible to cursor.next().
values.push(3);      // Commits and invalidates the existing cursor.
cursor.next();       // Traps: invalid or structurally modified iterator.
```

Script adapters retain cursors and callbacks through ordinary traced fields and
closures. A callback may call `next` on the same adapter: no adapter-wide busy
flag rejects it. Normal traps, cancellation and stack checks still apply.
Roots, checked call routes and exact retained computation bodies preserve GC and
reload safety independently of
iteration validity. Guarded sequence edits, mutation commits and hash
callback guards remain enforced. Custom iterators own their consistency policy;
the Iterator/Iterable traits do not impose a universal collection lock.

Host retention uses the normal rooted-value API. A retained Script cursor
traces its source, callbacks and adapter state through ordinary fields. Ordinary
callback calls follow current routes; created closures retain exact bodies. Cursors
are not transferable across runtimes. They provide no
Eq/Hash, serialization of execution state, or script constructor.
See [iterators.kgr](../../examples/syntax/iterators.kgr).

## Host boundaries and metadata

Filesystem, network, timers, logging sinks and application services are host APIs.
The native library mechanism does not implicitly grant them authority. Host-owned
Rust state remains outside the script heap and uses declared Host fields and methods.

Executable contracts carry checked identities, signatures, associated outputs,
selected callables and concrete layouts. Metadata supports verification, interface
dispatch, reload, tooling and reflection within declared policy. Source-free artifact
loading verifies the executable contracts and checks Native demands against the
actual installation. Backends
consume checked executable facts and may fall back before entering unsupported
functions; interpreter fallback is not a native-code performance claim.
