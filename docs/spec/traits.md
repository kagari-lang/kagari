# Kagari Trait and Interface System

This document defines Kagari traits and their use as interface value types.

The main goal is to preserve useful abstraction mechanisms from Rust-like languages while keeping the script-facing model closer to Kotlin interfaces than Rust trait objects.

Reflection rules are defined separately in [reflection.md](reflection.md).
The 31 language traits are declared in [authored core source](../../library/core/),
in the `ops`, `cmp`, `hash`, `fmt`, `iter` and `convert` modules. They are checked
as ordinary source traits, whether or not the host installs stdlib. Reserved
`#[lang = "role"]` attributes identify declarations for syntax and implicit value
rules. An application trait with the same name does not acquire that role.
The [collection literal traits](../../library/core/core/ops.kgr) use static
dispatch. `FromElements` and `FromEntries` share `CollectionLiteral` as a
parent. `FromRepeat` inherits `Element` from `FromElements`.
Source checking and Rust provider installation are separate. Linking matches
demanded Native declarations to independently authorized implementations.
Source-free hosts consume these records directly; no separate declaration binary
is required. User-program artifacts carry the checked executable records they need.
Security rules are defined separately in [security.md](security.md).
Host interop rules are defined separately in [host-interop.md](host-interop.md).
Runtime model rules are defined separately in [runtime.md](runtime.md).

## Design Goals

- support static polymorphism through generic trait bounds
- allow trait names to be used directly as interface value types
- support runtime interface dispatch without script-visible Rust borrowing concepts
- support runtime downcast through concrete type identity
- avoid lifetime parameters and borrow-driven object-safety complexity
- keep the implementation model compatible with a GC-backed runtime

## Scope Exclusions

Kagari traits do not reproduce all of Rust's trait features.
The current trait scope excludes:

- script-level `dyn` trait-object syntax
- Rust-style trait object syntax such as borrowed or boxed `dyn` trait objects
- lifetime-parameterized traits
- lifetime- or const-parameterized associated types
- specialization
- negative impls
- auto traits
- higher-rank bounds
- higher-kinded type parameters and projection-heavy solving beyond the bounded associated type normalizer

## Current interface conversion boundary

[Comparison eligibility](value-semantics.md#accepted-comparison-design) requires
interface-level PartialEq for interface `==` and rejects `===`/`!==` whenever either
operand is an interface. Value receivers remain allowed under checked conversion
rules. Boxing grants neither comparison capability nor identity.

Intrinsic implementations follow the same conversion rule: for example,
`val view: Debug = 42`, `val text: Display = 42` and `val key: Hash = 42`
retain the operations used by static calls. Tuple protocols and default nominal
Debug also remain available through compatible interfaces; boxing adds no protocol.

Concrete applied implementations can become interface values, including generic
receiver shapes such as `Vec<T>` becoming `List<T>`. Existing interface values
upcast through declared parents. Their arguments remain invariant, and their
checked associated outputs and receiver generations are preserved. Ordinary
trait-bound calls do not require a universal Object type.
Identity operators require statically known concrete object operands, as specified
in [value semantics](value-semantics.md#operators-and-defaults).

A declared bound supplies interface-construction evidence for a type parameter or
an associated projection already proved by the bounded solver. Inside a trait's
default method, its own `Self` can use the enclosing trait bound in the same way.
For example, assigning `self` to `Iterator<Item = Self::Item>` in an
`Iterator` default requires the exact item equality. This works in specialized
functions and methods, including overrides, private helpers and retained closures.

```text
trait Read { fn read(self) -> i32; }
trait Child: Read {}
trait Marker {}
fn erase<T: Read>(value: T) -> Read { value }
fn parent<T: Child>(value: T) -> Read { value }
fn marker<T: Marker>(value: T) -> Marker { value }
trait Eraser {
    fn erase<T: Read>(self, value: T) -> Read { value }
}
```

Construction evidence is independent of method operations, so a methodless trait
still requires a proven implementation. Generic arguments remain invariant;
associated outputs and parent views must satisfy the complete requested target.
Static-only bounds such as Default remain valid for static calls and provide no
dynamic construction capability. Unsupported projection solving is not implied.

A bound grants no object upper bound: permitted scalar, managed, installed host
and already-compatible interface receivers retain their existing categories.
Interface inputs must satisfy existing generic bound rules; this does not add
blanket self-conformance for arbitrary source interfaces. Construction preserves
once-only evaluation and the selected implementation generation. Retained closures
can construct later using their pinned evidence, including after reload. This
provides neither Any nor downcasts, broader host-reference escape, nested-container
conversion or common-trait inference.

A [blanket impl](#blanket-trait-implementations) can match a type parameter;
this does not make a trait eligible for dynamic dispatch. Closed Native
implementations may also define protocols on nominal interface values. Their
signatures, type-owned protocol ownership and executable targets are checked by
the same declaration/proof owners. The standard library's collection-interface
`Debug` is ordinary script. Identity `Iterable` for the applied
`Iterator<Item = T>` interface is an explicit Script implementation in
[core::iter](../../library/core/core/iter.kgr), not an implicit conversion or a
blanket implementation for `I: Iterator`. A concrete type may explicitly
implement both traits; each remains subject to ordinary coherence checks.

## Accepted interface conversion context

An implicit interface conversion checks a target supplied by the program's type
context; it does not choose a target by searching for a common implemented trait.
A variable annotation, existing assignment destination, declared function
parameter/return type or declared field type can supply that target. An enclosing
interface context flows into each completing `if`/`match` branch. Each conversion
must satisfy the target's dynamic compatibility, implementation, argument and
associated-output requirements. A type annotation or signature is sufficient;
this decision adds neither a mandatory cast at every branch nor `dyn` syntax.

Without a supplied target, `if` and `match` do not enumerate common traits or
choose a shared parent interface. They also do not use an interface-typed branch
as a conversion target for another branch, in either operand order. Reject
incompatible branch types with a diagnostic asking for an explicit target type.
Branches already having the same interface type can merge without an annotation:
no interface conversion is needed. Identical concrete types, ordinary literal
and constructor inference (such as integer literals and `None`/`Some`), existing
non-interface readonly adaptation and non-completing branch handling remain
unchanged. Restrict interface conversion, not ordinary type inference.

The following behavior sketch assumes A and B implement Read:

```text
val inferred = if flag { A {} } else { B {} };          // Rejected.
val selected: Read = if flag { A {} } else { B {} };    // Allowed.
val matched: Read = match tag { 0 => A {}, _ => B {} }; // Allowed.

val view: Read = A {};
val mixed = if flag { view } else { B {} };             // Rejected.
val explicit: Read = if flag { view } else { B {} };    // Allowed.
val other: Read = B {};
val existing = if flag { view } else { other };         // Allowed.

fn choose(flag: bool) -> Read {
    if flag { A {} } else { B {} } // The return type supplies the target.
}

fn consume(value: Read) { /* ... */ }
consume(if flag { A {} } else { B {} }); // The parameter supplies the target.
```

Choosing an interface target makes type erasure deliberate; it is not an
allocation-free guarantee. The current runtime prepares interface metadata and
allocates a wrapper when constructing an interface. Copying an existing interface
value is not another construction, and a dynamic method call does not inherently
rebox its receiver. A generic trait bound alone does not construct an interface.
Keep representation and performance claims separate from the type syntax.

[Collection conversions](collection-access.md#conversion-and-dispatch) and
[range endpoints](syntax.md#range-expressions) use the same supplied-target
rule. An interface-typed endpoint does not supply context to its sibling.
A generic bound authorizes a compatible conversion at these sites; it does
not cause interface allocation when no conversion is requested.

## Associated Constants

Traits may declare scalar associated constants, with an optional default:

```kagari
trait Limit { const VALUE: i32 = 21; }
struct Number {}
impl Limit for Number { const VALUE: i32 = 42; }
fn limit<T: Limit>(value: T) -> i32 { T::VALUE }
fn main() -> i32 { <Number as Limit>::VALUE }
```

The annotation is mandatory. Supported types and initializers use the same v1
const-safe rules as module constants: `()`, `bool`, `char`, and primitive numeric
types, scalar operations and references to module constants. Character constants
support equality/order comparisons but no arithmetic or implicit integer conversion;
conversion or default calls do not become const-safe. Initializers are checked
even when unused, using the existing evaluation budget and overflow traps.
Generic-dependent values, String/object values, script calls and host calls are excluded.
Required constants must be defined in the impl; an explicit definition overrides
the default and must have the declared type. Unknown or duplicate definitions
are errors. Associated constants are not module-scope names or exports.

An inherent impl defines a constant directly on its receiver; no trait declaration
is needed. Both type and initializer are required. For example:

```kagari
struct Limits {}
impl Limits {
    const STEP: i32 = 21;
    pub const MAX: i32 = Self::STEP * 2;
}
```

`Limits::MAX` selects the applicable inherent member before trait candidates.
Visibility applies to the member itself; importing the owner (even under an alias)
does not expose its private constants. A generic owner requires its arguments,
e.g. `Sized<Limits>::WIDTH`, and the applied receiver must satisfy the impl bounds.
Same-named inherent constants on overlapping receivers are rejected. Initializers
may reference other local constants, including via `Self::STEP`; cycles and
invalid unused definitions are errors. A client function reads the provider's
checked scalar, not a runtime field or a new module-level export. This does not
permit cross-module references in constant initializers.

For trait lookup, `T::VALUE`, `Self::VALUE` and concrete type paths use satisfied
bounds or implementations, including supertraits. Multiple trait candidates are
ambiguous. If `Limits` also implements a trait `DefaultLimit` declaring `MAX`,
`<Limits as DefaultLimit>::MAX` selects the trait member and `Limits::MAX` the
inherent one. Both accesses lower to their checked scalar values.

A trait declaring associated constants, and every trait inheriting it, supports
only static dispatch: it cannot be used as an interface value type. The same
rule is enforced when verifying artifacts. Native host method tables cannot
supply associated constants; script impls on host types may supply them.


## Generic Associated Types

Traits may declare a type constructor whose inputs are type parameters:

```kagari
trait Family {
    type Item<T: PartialEq>: PartialEq;
    fn make<T: PartialEq>(self, value: T) -> Self::Item<T>;
}
struct Identity {}
impl Family for Identity {
    type Item<U> = U where U: PartialEq;
    fn make<V: PartialEq>(self, value: V) -> V { value }
}
fn make<F: Family>(family: F) -> F::Item<i32> { family.make(42) }
fn main() -> i32 {
    val value: <Identity as Family>::Item<i32> = make(Identity {});
    value
}
```

Each constructor binder is identified by its owning associated declaration and
position, separately from trait, impl and method parameters. Renaming a binder
does not change a contract. Every impl must define each constructor with the
same arity. Trait input bounds apply even when omitted from the impl; an impl
may restate them but cannot add requirements. Inline input bounds and trailing
`where` predicates are supported. Each definition is checked under those input
assumptions, including its declared output bounds, even when unused.
These assumptions also apply inside a type alias and to an outer parameter
constrained by a member's `where` clause. A projection or type application
on the left side of a predicate must satisfy its own input requirements.

`T::Item<U>`, `Self::Item<U>` and `<T as Family>::Item<U>` retain both the applied
trait inputs and member inputs in checked signatures. Inherited families use
the declaring parent trait, preserving its applied arguments. Static calls and
default methods normalize projections in the shared bounded normalizer during
compilation. Concrete executable layouts and calls contain no runtime family
lookup or generic specialization. Unknown members, wrong arity, invalid inputs,
stronger impl bounds, recursive definitions and invalid output bounds are
compile errors; loading checks their portable metadata before execution.

A trait declaring a family, and every trait inheriting it, is static-only.
Binding a family as an ordinary equality output (`Family<Item = i32>`) is not
supported. Native host method tables cannot supply families; script impls on
host types can. Lifetime and const parameters, associated type defaults,
first-class type constructors, higher-kinded parameters and unrestricted
projection solving remain excluded.

See [generic-associated-types.kgr](../../examples/syntax/generic-associated-types.kgr)
for a runnable example returning `42`.

## Core Model

Kagari traits serve two script-facing purposes:

1. static trait constraints for generic code
2. ordinary interface value types for dynamic dispatch

There is no script-visible split between a trait name and a separate `dyn` trait-object type.
A trait name can be used directly as a type when a value is handled through that interface.

Example:

```kagari
trait Display {
    fn to_string(self) -> String;
}

fn show(value: Display) -> String {
    value.to_string()
}
```

This is an interface call.
The runtime may represent it internally with a value handle, concrete type id, and vtable, but script authors do not write or reason about Rust trait objects.

## Type alias bounds and interface values

[Transparent aliases](syntax.md#transparent-type-aliases) preserve the target's
ordinary type rules. An alias's inline and `where` bounds are enforced at every
application, including parameters absent from its normalized result. The target
must also be well formed under the alias's own declared bounds; a caller cannot
repair an invalid alias declaration by choosing a stronger argument.

```text
trait Marker {}
struct Tagged {}
impl Marker for Tagged {}
type Erased<T: Marker> = i32;
fn valid(value: Erased<Tagged>) -> i32 { value }
```

`Erased<Tagged>` is the same value type as `i32`, but `Erased<bool>` is invalid
without a `Marker` implementation for `bool`, even though normalization erases
`T`. An invalid type argument or an unsatisfied bound inside that argument remains
an error as well. Similarly, if `Box<T>` requires `T: Marker`, then
`type Wrapped<T> = Box<T>;` is invalid; the alias must declare the needed bound.
These checks apply in unused declarations, signatures, aggregate fields and body
type annotations, not only constructor calls. Unlike Rust's ordinary type-alias
bounds, Kagari's alias bounds are obligations, not documentation-only restrictions.

Projection predicates survive erasure too. For example,
`type Erased<T: Carrier> where T::Item: Marker = i32;` still requires the selected
`Carrier::Item` to implement `Marker` at every application. Both `T::Item` and
`<T as Carrier>::Item` resolve using the alias's inline and `where` bounds.
Alias uses inside generic associated types retain the associated member's own
binders and bounds, not just its enclosing trait's context. Imported and local
supertrait requirements and alias arguments are refined together, so declaration
order or an import cannot drop a required obligation. These are the ordinary
projection and bound rules applied to aliases, not a separate trait system.
Substitution of obligations obeys the [compiler expansion limits](syntax.md#transparent-type-aliases)
before materialization, even when the resulting value type erases those arguments.

A trait used as an interface value type may be the target of an alias, subject to
the usual interface-value restrictions:

```text
trait Read { fn read(self) -> i32; }
type Reader = Read;
fn pass(value: Reader) -> Read { value }
```

This does not make `Reader` a trait declaration or a trait-bound alias.
`fn bad<T: Reader>() {}` and `impl Reader for SomeType { ... }` are rejected;
the bound or trait side of an implementation header must name the actual trait
(or its ordinary `use` rename). Associated types and their definitions retain
their existing rules; module aliases do not introduce another associated-type
or trait-implementation mechanism.

## Static Trait Bounds

Static trait bounds are used by generic functions and generic types during type checking.

Example:

```kagari
fn show_static<T>(value: T) -> String
where T: Display
{
    value.to_string()
}
```

The important properties are:

- trait bounds participate in name resolution and type checking
- method lookup may be resolved statically for generic code
- no runtime interface object is required in the common static generic case
- no downcast is involved

Bounds resolve in their declaring generic scope. A `where` predicate constrains
the written type: it may be a parameter, a projection, a composite such as
`Box<T>`, or a concrete type. For `struct Wrap<T> where Box<T>: Marker {}`,
using `Wrap<i32>` requires `Box<i32>: Marker`, not `i32: Marker`. A closed
requirement is checked even on an unused declaration; an unknown subject is a
name error, not evidence for the bound.
Methods inherit their impl's inline and `where` constraints. A method's own
constraints apply only within that method. If a method declares a parameter with
the same name as an inherited parameter, its uses and bounds refer to the method
parameter; the outer parameter's constraints are not combined with it.
An implicit receiver can still contain the outer parameter and retains its bounds.
Parameter equality uses the declaring owner and position, so same-spelled inner
and outer parameters cannot exchange values merely because their names match.
Implicit `Self` is identified by its trait; substitution in impl signatures and
trait calls replaces only that trait's `Self` throughout composite types.

All bounds resolve to ordinary nominal trait applications in HIR and portable
contracts, retaining declaration identity, ordered type arguments and associated
output bindings. Invalid bounds retain navigation and inherited invalid references
are reported once. Applied bounds such as `Show<i32>` use the same representation
for standard-library and application traits. Local impl
headers may apply a generic trait to concrete types or impl parameters; the
checked method contract substitutes those arguments, validates declared
trait-parameter bounds and retains them in the
interface-table ABI. Private generic
functions now infer argument types and compile reachable concrete instances,
including calls through existing concrete trait implementations. Instances are
deduplicated by declaration and arguments, with configurable growth limits.
Public functions require concrete signatures. Generic impl methods specialize
at reachable concrete receivers. Dynamic interface tables likewise specialize
reachable impl templates by declaration and concrete type arguments.
Static trait-method calls infer method-local generic arguments from their
arguments and expected result, check those arguments against the method's
bounds, and specialize reachable local or dependency-defined implementations.
The method's arguments follow the implementation's type arguments in the
concrete instance key. Dynamic calls instead select fixed-signature interface
slots on an already applied interface.

### Contextual static factories

A trait-qualified associated function can infer its implementing Self from the
expected result type using its declared result shape. For a trait declaring
`fn make() -> Self`, `val item: Item = Factory::make()` constrains Self to Item,
then ordinary implementation selection must prove Item implements that actual
Factory declaration. This is not interface construction or a name-based intrinsic.
The same rule applies to [Default](builtins.md#default-construction), aliases and
generic expected types with matching bounds. Existing annotation, assignment,
parameter, return and field contexts supply constraints. Structural results use
the existing bounded solver; inverse associated-result projection solving is not
added. Without sufficient constraints, Self remains uninferred even if only one
implementation exists. Incompatible or unproven receivers remain diagnostics.
Concrete `Item::make()`, generic `T::make()` and qualified
`<Item as Factory>::make()` retain ordinary static dispatch and ambiguity rules.
A bound operation's owner type is distinct from a value-level receiver. Only a declared `self` parameter consumes a receiver value;
a static call forwards precisely its declared value arguments, even when empty.
The selected operation identity and lexical type evidence remain checked across
reload; ordinary calls select the current implementation, including calls made
from retained closure bodies. This is not runtime trait inference.

### Operation-specific bounds

Generic functions declare the operations their bodies require, including operand
and associated result types. For example:

```text
use std::ops::{Add, Neg};
fn negative<T: Neg<Output = T>>(value: T) -> T { -value }
fn add<T: Add<T, Output = T>>(left: T, right: T) -> T { left + right }
fn negate_to_output<T: Neg>(value: T) -> T::Output { -value }
```

These bounds admit user-defined implementations, not just primitive numbers.
Comparison requires PartialOrd, or Ord when a total order is required. Computing
a hash requires Hash alone. Equality requires PartialEq. No broad numeric bound
implicitly grants unrelated arithmetic or comparison operations. SignedNumber and
OrderedNumber have no special meaning: without a declaration they are unknown
traits, and user declarations with those names are ordinary traits. Operators
still select validated core language-role identities, not same-spelled traits.

Specialization selects typed operations for these requirements, including
primitive Neg/Add/Sub/Mul/Div/Rem adapters. Binding Output and leaving it as a
projection are both supported; neither permits a mismatched executable result.
Primitive execution retains [failure semantics](failure-semantics.md),
the [script overflow policy](value-semantics.md#explicit-integer-arithmetic)
at the declared width and once-only ordered evaluation. A user
implementation executes its own checked body. A static bound does not require
runtime trait lookup or construction of an interface value.

### Generic aggregates

Struct, enum and trait headers retain both inline bounds and trailing `where`
predicates. On a trait, `where` follows the supertraits, as in
`trait Reader<T>: Base where Box<T>: Marker {}`. Members can use the header
assumptions; a use of `Reader<T>` as a bound, interface type or implemented
trait must establish its substituted requirements. Type applications such as
`Cell<i32>` check arity and preserve declaration identity through imports and facades. Independent
signature queries check applied bounds in parameters, returns, fields and payloads
after constructing the shared aggregate catalog. Body analysis consumes those
signatures and checks local annotations and constructors.
Constructors infer arguments from field or variant payload values. Field access
substitutes the receiver's concrete arguments. For example:

```kagari
struct Cell<T> { var value: T }
enum Packet<T> { Data(T) }
fn read<T>(cell: Cell<T>) -> T { cell.value }
fn main() -> Packet<i32> { Packet::Data(read(Cell { value: 7 })) }
```

Reachable aggregate instances use layouts keyed by declaration plus arguments.
They share the configurable instantiation budget with function instances, including
across module boundaries. Recursive growth is rejected before execution. Explicit
constructor arguments and contextual inference can supply parameters absent from
fields/payloads; arguments that remain unknown produce a diagnostic. Public generic
type templates and public inherent method templates are permitted. Inherent
methods, including static associated functions, instantiate from checked calls
within the compiled source graph. A host can bind a generic member only when the
installed product contains executable evidence for that exact application;
public metadata alone does not create an executable specialization. Public script
free-function entries still require concrete signatures.

## Ordinary Associated Types

An associated type is an output of a trait implementation. It is identified by
its owning trait declaration and member, separately from the trait's input type
arguments. Two implementations with the same receiver and trait inputs cannot be
distinguished by assigning different associated outputs.
For example, a field of type `C::Iter` declared under `C: Iterable`
still names the same cursor when used under `C: Iterable<Item = i32>`.
The added item constraint remains an obligation on the application.

```kagari
trait Reader {
    type Item;
    fn read(self) -> Self::Item;
}

struct Number { val value: i32 }
impl Reader for Number {
    type Item = i32;
    fn read(self) -> Self::Item { self.value }
}

fn read<R: Reader>(reader: R) -> R::Item { reader.read() }
fn read_integer<R: Reader<Item = i32>>(reader: R) -> i32 { reader.read() }
fn read_qualified<R: Reader>(reader: R) -> <R as Reader>::Item { reader.read() }
fn read_interface(reader: Reader<Item = i32>) -> i32 { reader.read() }
```

`Self::Item` refers to the current trait's associated member. `R::Item` requires
one applicable trait bound declaring that name. If multiple bounds declare it,
use `<R as Reader>::Item`. A qualified projection must be justified by the
receiver's bounds or a valid concrete implementation; spelling a binding in the
qualified trait does not create a new equality proof.

Trait references accept associated equality bindings after positional arguments,
for example `Reader<i32, Item = String>`. Unknown, duplicate, or out-of-order
bindings are errors. A bound may leave outputs unspecified. A trait used as a
value type must bind every associated type; its method parameters and results
are checked after replacing those projections. Different output bindings denote
different interface types and cannot be exchanged implicitly.

Declarations can constrain outputs, as in `type Item: Display;`. Generic functions
can add projection constraints, as in `where R::Item: Display`. These constraints
are checked against implementation definitions and concrete call arguments, and
are available for static method lookup on the projected value. Generic impls may
define outputs in terms of their own type parameters.

An output bound can directly equate another trait's output with a sibling.
Given `type Reader: Read<Value = Self::Element>` in `Family`, the static bound
`F: Family<Reader = R>` implies that `F::Element` is `<R as Read>::Value`.
The caller must still prove that `R` implements `Read` with the required
inputs. All written equalities must agree. This rule uses a direct projection
on the declaring `Self`. It does not infer parameters by inverting a type
constructor or supply missing bindings on an interface value. A generic
projection can use `F::Element` or `<F as Family>::Element`. An explicit
equality inside a qualifier must already appear in the receiver's bounds
at declaration resolution. Constraints on `F::Element` remain available
on the equal projection in the scope that proves the equality.

The same equalities apply across dependent bounds in a declaration, including
inherited requirements. For example, `C: Iterable<Iter = ArrayCursor<i32>>`
and `D: Iterable<Item = C::Item>` imply `D::Item = i32` in either order.
This applies to an explicit callback parameter as well as a loop binding.
The receiver, declaring trait, positional arguments, associated declaration
and any family arguments must match. An equality for one application cannot
authorize a different application with a same-named output. Conflicting
requirements cannot justify a projection by choosing one inheritance path.
The same checks apply to explicit receivers of qualified methods and
constants. A method implementation is checked under the substituted
declaration's predicates. It cannot establish agreement by adding a
stronger predicate of its own. When two method inputs become the same
type at a call, that type must meet both sets of obligations.

Implementation checking substitutes the concrete receiver for the declaring
trait's `Self` in output bounds. For `Reader { type Item: Describe<Self>; }`, an
`impl Reader for Counter { type Item = Other; }` requires `Other: Describe<Counter>`;
an implementation for another receiver does not satisfy that requirement. Sibling
associated projections use the same substitution. Nested trait value types retain
their own receiver context and the ordinary restrictions on erased `Self`.

Projection templates remain in checked signatures and canonical ABI metadata.
Reachable static calls normalize them to concrete types during monomorphization;
no runtime generic specialization or runtime projection lookup is introduced.
Cross-module analysis and artifact loading use declaration identity, including
for same-spelled members on unrelated traits. Loading rechecks associated schemas,
method contracts and output bounds before execution.

Every trait impl must define each declared output exactly once. Defaults,
recursive definitions and associated types in inherent impls are rejected.
Type-parameterized families and scalar constants are defined below. Host implementations declare their ordinary
associated outputs in the same offline interface used for runtime registration;
see [Host Associated Outputs and Interfaces](#host-associated-outputs-and-interfaces).

See [associated-types.kgr](../../examples/syntax/associated-types.kgr) for a
runnable example returning `42`.

## Interface Value Types

A trait name used as a value type denotes an interface value.

Example:

```kagari
val effect: SkillEffect = BurnEffect { rounds: 3 }
effect.apply(ctx, caster, target)
```

Conceptually, an interface value carries:

- a handle to the underlying value
- the concrete runtime type id
- the interface trait id
- a dispatch table for interface methods

This is closer to Kotlin interface values than to Rust's borrow-dependent trait object model.
The value may refer to a GC-managed script object, a boxed script value, or a host-backed value depending on the runtime representation.

## Runtime Representation

A useful internal representation is:

```text
InterfaceObject {
  data: ValueHandle,
  concrete_type_id: TypeId,
  trait_id: TraitId,
  vtable_id: TraitVTableId
}
```

The runtime layout is implementation-defined, but the semantic model preserves:

- dynamic method dispatch
- concrete runtime type identity
- retained identity for future `is<T>` and `downcast<T>` checks

These script-level runtime type tests are planned; they are not executable yet.

This representation is internal.
This representation does not introduce script-visible `dyn` syntax, lifetime parameters, `Sized` rules, or Rust object-safety terminology.

## Trait Declarations

Trait declarations use this surface syntax:

```kagari
trait TraitName<T1, T2> {
    fn method(self, x: T1) -> T2;
}
```

See the [trait grammar](syntax.md#traits) for required members and Script defaults.

Trait members are limited to:

- methods, optionally with checked default bodies that supply omitted script impl methods
- ordinary associated types, optionally constrained by trait or standard bounds
- scalar associated constants and type-parameterized associated types for static dispatch

## Trait Implementation

Trait implementation is distinct from inherent `impl`.

For example, a package can implement an imported trait for its own generic type:

```kagari
use core::fmt::Display;
use alloc::string::String;

struct Label<T> { val value: T }

impl<T: Display> Display for Label<T> {
    fn display(self) -> String { self.value.display() }
}
```

`impl<T> Label<T>` without a trait introduces inherent methods or constants instead. See the
[impl grammar](syntax.md#impl-blocks-and-methods) and [coherence rules](#coherence-guidance).

### Blanket trait implementations

A trait impl may use its own type parameter as the entire receiver, not just
inside a pattern such as `Holder<T>`. For example:

```text
trait Marker {}
trait Ready<A> {}
impl<T: Marker> Ready<T> for T {}
```

If `Job: Marker`, the impl proves `Job: Ready<Job>`, not `Job: Ready<bool>`:
the two occurrences of `T` must denote the same type. The same proof works in
generic code given `T: Marker`. This rule is for trait impls, not inherent impls;
it neither relaxes standard-protocol ownership nor creates an interface value.

Blanket methods use ordinary value passing. Passing an object as `self` preserves
its identity and aliases. A boxed value still passes a shallow snapshot.
Frame rooting, cancellation and trap cleanup are unchanged. A bare-receiver
blanket must be present at initial publication: [compatible reload](module-activation.md#compatible-declaration-changes)
cannot add an impl for existing types. A retained caller keeps its selected body
and type environment; an ordinary call inside it uses the current implementation
of the already checked declaration.

## Generic Bounds

Trait bounds support:

- direct type parameter bounds in parameter lists
- trailing `where`

Example:

```kagari
fn sort<T>(xs: Vec<T>)
where T: Ord
{
    ...
}
```

Bounds are simple trait references:

```kagari
where T: Display + Clone
```

A `where` condition that does not depend on `Self` or a generic parameter must hold
when the declaration is checked, even if it is never used. In a trait `Sequence`,
`where Sequence: Eq` tests the named interface type, not the implementing `Self`.
A resolved type without the required implementation is an unsatisfied bound, not an
unknown name. Check the whole condition: `where Receiver: Accepts<T>` still depends
on `T` and must be proved for the chosen application.

Ordinary associated projections and associated equality bindings are supported.
Higher-rank bounds, arbitrary type equalities and implicit type-level computation
remain outside the implemented scope.

## Interface Compatibility Rules

An applied trait can be used as a dynamic interface only if erasing the concrete
receiver still leaves every member's complete call contract expressible and
checkable by the caller. Apply trait arguments and associated bindings before
checking the interface and all its parents. Eligibility is structural, with the
same rules for standard and user traits, including those with closed Native impls.

One incompatible member or parent rejects the entire trait application as an
interface. The declaration itself remains legal for concrete calls and generic
bounds. Do not silently omit members, erase their signatures into different
types, or add a static-only-member escape marker. Authors can separate a dynamic
base trait from a static extension trait when both surfaces are needed.

| Surface | Dynamic compatibility rule |
| --- | --- |
| Receiver | Methods must have `self`; its concrete type may be erased. |
| Other parameters and return type | No unresolved `Self`, including nested occurrences such as `Option<Self>`, tuples or function signatures. All types must be representable by the runtime value model. |
| Ordinary associated types | Bind every output to a caller-known type; normalize projections and check its declared bounds for hidden `Self` dependencies. |
| Trait type parameters | Resolve through the applied interface type and check their bounds. |
| Method type parameters | Static-only. A method-local type parameter on any declared or inherited member prevents use as an interface value. |
| Method bounds | Must be checkable from the interface contract, method arguments and available evidence; no additional dependency on the hidden concrete receiver type. |
| Parents | Every applied parent recursively satisfies these rules with consistent arguments and associated outputs. |
| Associated functions without `self` | Static-only; their presence prevents the trait from becoming an interface. |
| Associated constants | Static-only in the current language scope, including inherited constants. |
| Generic associated types (GATs) | Static-only in the current language scope, including inherited families. |
| Default methods | Same signature and bound checks as required methods; a body does not exempt a member. |

Fixed associated outputs may contain type parameters already known in the
enclosing generic context. They need not all be closed types such as i32.
Bindings may come from annotations, applied parents or valid contextual
inference; missing outputs cannot be invented or implicitly erased. For example:

```text
trait Reader {
    type Item;
    fn read(self) -> Self::Item;
}

Reader<Item = i32> // Eligible: the result is i32.
Reader<Item = T>   // Eligible when T is known in the enclosing checked context.
Reader            // Rejected if Item cannot be determined from context.

trait CloneLike {
    fn copy(self) -> Self;
}
// CloneLike remains a valid static trait, but cannot be an interface type.

trait Mapper {
    fn map<T: Display>(self, value: T) -> String;
}
// Mapper is a static trait even though its bounds do not depend on Self.

trait Related<T> {}
trait Processor {
    fn process<T: Related<Self>>(self, value: T);
}
// Processor is static-only: its method has a type parameter and a bound on Self.

trait Source {
    type Item: Related<Self>;
    fn read(self) -> Self::Item;
}
// Binding Item does not remove Related<Self>; Source remains static-only.
```

The implicit receiver implementation of its own declared trait is not a forbidden
extra Self requirement. What must not escape is an unresolved concrete-receiver
dependency that the caller needs to construct arguments or verify a call. Self
inside an implementation/default body is checked normally; its presence in a
body alone does not make the public interface incompatible.

Kagari's PartialEq is incompatible because `eq` takes `other: Self`; Eq is
incompatible through that parent. Debug, Display and Hash are checked by their
actual signatures, not rejected by reserved identity. `Iterator`, `Iterable`,
`Index` and `IndexSet` must satisfy the same exact applied-output and parent
checks, without a name exemption. For example, `Iterable<Item = i32>` is a useful generic
bound. As a value it lacks `Iter`. The view
`Iterable<Item = i32, Iter = Cursor>` requires proof of
`Cursor: Iterator<Item = i32>`. A dynamic `iter()` then returns precisely
`Cursor`. Binding a different cursor, even with the same item, cannot
change the implementation's associated type. GAT/constant exclusions
are explicit support limits, not consequences of the rule about Self. Method-local
type parameters likewise restrict the dynamic surface, not static trait use.

Diagnostics should identify the offending member/parent and the reason, such as
`CloneLike cannot be used as an interface: method copy returns erased Self`.
Local/imported declarations and independent executable validation must enforce
the same structural contract, including unused parameter/result types, fields and
nested value types. An impl header or trait bound names a static contract and does
not by itself request a dynamic value. Lowering and execution consume checked interface
facts rather than applying separate eligibility heuristics. The
[explicit conversion context](#accepted-interface-conversion-context) determines
which interface the user requests; compatibility determines whether it is legal.

## Generic Methods

Trait methods and inherent methods may have generic parameters in the syntax.

Generic trait methods remain callable on concrete types or through static
bounds. Each call supplies its method type arguments, proves their constraints,
and selects a Script implementation. An ordinary Native method cannot
introduce method or enclosing impl binders. A trait that declares or
inherits such a member cannot be used as a dynamic interface value type, even if
the member is never called. A trait's own type parameters are different: for
example, `Forward<i32>` can be a dynamic interface if each method has a fixed
signature after applying `i32`.

An extension trait can provide generic methods or results containing
`Self` for a dynamic-compatible trait without adding interface slots.
For example, `IteratorExt::filter` on `I` returns `FilterIterator<I>`.
With an `Iterator<Item = i32>` receiver the helper call is still static.
The adapter's calls to that cursor's `next` use the supplied interface.

## Receiver Model

Value structs use ordinary `self` and ordinary parameter passing for
inherent, trait, derived, generic and async calls. A receiver is a
[snapshot](value-semantics.md#value-struct-snapshots). Returning a
replacement never writes it back implicitly. An implementation can
mutate a shared referent under its existing permissions.

Kagari has a non-Rust reference model, so method receivers are simple and do not imply Rust-style borrowing.

Receiver form:

- `self`

Receiver semantics:

- `self` receives the ordinary value
- receiver passing uses the ordinary parameter value model

This is intentionally not Rust borrowing.

Implicit trait selection for `x.sin()` and `Player::make()` uses traits
declared in or imported into the calling module, including its prelude.
Changing those imports can change the selected method or introduce ambiguity
even when the calling function's text is unchanged.
`use std::math::FloatMath as _;` admits the trait's methods without binding its
name. A reference to `std::num::ParseError` makes Std implementations participate
in checking but does not import `FloatMath`. Imports affect candidate lookup,
not whether an existing implementation proves a bound or conflicts with another.

Methods from a receiver's declared bounds or interface type remain available
through that surface, including inherited methods. Explicitly qualified trait
calls resolve the written trait path. The compiler-recognized language protocols
retain their checked call and operator rules.

## Planned Downcast

The following syntax and behavior are a design target, not current executable
features. Downcast is defined in terms of concrete runtime type identity, not generic trait reasoning.
The [execution plan](../interface-downcast-plan.md) owns the accepted return
contracts, scope, access/reload decisions, remaining design gates and DC01-DC04.

Proposed call shapes, using the existing generic-call syntax:

```text
x.is::<Player>()       -> bool
x.downcast::<Player>() -> Option<Player>
```

Downcast model:

- every runtime heap object or host-registered value has a concrete type id
- interface values preserve the concrete type id
- `downcast<T>` succeeds when the stored concrete type id matches `T`
- `is<T>` is a non-consuming boolean check over the same rule

This is much simpler than attempting to infer downcast through trait structure.

## Relationship Between Traits and Downcast

Traits are not the mechanism that determines downcast validity.

Instead:

- traits describe callable capability sets
- interface values carry runtime concrete type identity
- downcast works because concrete type identity is preserved

This avoids conflating:

- compile-time capability reasoning
- runtime type tests

## Type-Checking Guidance

Selection matches the receiver and the applied trait's ordered arguments with
one substitution. Call arguments and the expected result can determine a binder
that the receiver alone does not fix. A matching pattern is only a candidate:
the checker must prove its substituted bounds from visible implementations or
the caller's bounds, then normalize associated outputs to check any requested
equalities. It does not guess an undetermined argument or use a goal to prove
itself. Search is bounded and cancellable; ambiguity, a cycle or exhausted
search is not evidence. Source-free executable verification checks the required
proofs against the executable dependency closure.

## Coherence Guidance

An `impl Trait<A, B> for R` belongs to the package of the module declaring the
impl. If that package owns `Trait`, the orphan check passes. Otherwise inspect
`R`, then `A`, then `B`, in order. At least one input must have a type constructor
owned by the impl package. No uncovered impl parameter may appear before the
first such input. A bare parameter or an unresolved projection containing an
impl parameter is uncovered there. A constructor covers its arguments, but it
is local only by its **own** identity: `[Local]` does not make the array type local.
Bounds and associated output bindings are not inputs to this check.

For example, given `game::api::Convert<S>`, the sibling module `game::compat`
may implement `Convert<bool> for i32`; an unrelated `plugin` may not. If `Score`
belongs to `plugin`, consider these alternative headers there:

| Header | Orphan check |
| --- | --- |
| `impl Convert<bool> for Score` | Passes: local receiver. |
| `impl<T> Convert<Score> for T` | Fails: uncovered `T` precedes `Score`. |
| `impl<T> Convert<Score> for [T]` | Passes: the array covers `T`; the next input is local. |
| `impl Convert<bool> for [Score]` | Fails: neither outer input is local. |

This is the rule for **all trait impls**, including conversions and registrations.
A package alias, re-export, or Rust binding does not transfer ownership. Inherent
methods have separate defining-module rules. Passing the orphan check neither
grants visibility nor proves that an impl satisfies its trait or protocol.

Two headers for the same trait conflict if their receiver and ordered trait
arguments can match the same application. Each header's binders are independent;
renaming `T` does not create a disjoint impl. In the [blanket example](#blanket-trait-implementations), a separate
`Ready<Job> for Job` conflicts even if `Job` does not implement `Marker` today.
Bounds and associated outputs do not distinguish overlapping headers, but
`Ready<i32> for Job` and `Ready<bool> for Job` have disjoint trait arguments.

Conflicts reject the whole [checked package closure](packages.md#checking-and-host-entries),
including unused sibling dependencies. Portable named impl headers undergo the
same orphan and conservative overlap checks. There is no declaration-order priority,
specialization or negative impl.

### Derived implementations

**[Built-in derive](syntax.md#built-in-derive).** Each
requested protocol contributes one implementation in the type's declaring
module. The same coherence rules apply to handwritten and derived headers.
An overlap for the same trait, including one in a sibling module, is an error
at both declaration sites.

| Request | Required for each declared member | Supplied method |
| --- | --- | --- |
| [Debug](builtins.md#derived-debug) | Debug | `fn debug(self) -> String` |
| [PartialEq](value-semantics.md#derived-comparison-and-hashing) | PartialEq | `fn eq(self, other: Self) -> bool` |
| Eq | Eq | None |
| [Hash](value-semantics.md#derived-comparison-and-hashing) | Hash | `fn hash(self) -> i64` |

Each implementation retains the type's own constraints and adds only its
protocol's member requirements. Every field and every variant payload counts,
including private, mutable and [uninhabited](syntax.md#never-type) members.
Check closed requirements at the declaration, even on unused variants.
For example, a payload of type `f64` rules out derived `Eq` and `Hash`.
Apply open predicates when selecting the implementation. A field of type
`Wrapper<T>` requires `Wrapper<T>: Hash` for a derived hash. An unconditional
implementation on the wrapper suffices. An unused parameter gets no new bound,
and the type itself remains usable without the derived bounds.

For `#[derive(Hash)] enum Chain<T> { End, Next(T, Chain<T>) }`, the header
is equivalent to `impl<T: Hash> Hash for Chain<T>`. Recursive calls within a
group of derived implementations share the group's external obligations,
translated to each receiver's parameters. A cycle cannot prove a missing
external bound. Recursion that forces unbounded growth of these requirements
is rejected.

The enclosing type must separately satisfy `PartialEq` under the derived
`Eq` bounds. A handwritten parent can suffice. Requesting `Eq` alone never
generates that parent. Requesting `Hash` alone is valid and grants no equality.
The usual [interface compatibility rules](#interface-compatibility-rules) apply.

## Host Interoperability

Traits and host object integration are separate concerns.

A host object may:

- implement script-visible traits
- be viewed through a trait/interface value
- participate in `is<T>` and `downcast<T>` if the runtime assigns it a stable concrete type identity

Host borrowing rules do not leak into the script trait model.
If a host-backed value is exposed through an interface, method calls must still respect host registration, declared access and call-boundary rules.
Concrete host types with a checked applied trait table satisfy matching static
trait bounds. Ordered arguments distinguish `Readable<i32>` from
`Readable<bool>` on the same host type. A specialized bound call selects the
mapped host method by declaration identity and uses the normal host call
contract. Native declaration arguments and associated outputs use the common `Ty`
model and explicit nominal identities.
Durable host root handles can also be converted to concrete interface values.

## Implemented Feature Set

The current trait system includes:

- trait declarations with methods
- concrete, patterned and conditional blanket trait impls, with compile-time selection
- generic trait bounds through `where`
- static method lookup through bounds
- trait names usable directly as interface value types
- interface dispatch through runtime vtables
- ordinary associated types, equality bindings and qualified projections
- concrete interface instances from generic implementations, including dependencies

## Remaining Scope

The current trait system excludes:

- script-level `dyn` trait-object syntax
- interface dispatch for traits requiring associated constants
- specialization
- interface dispatch for non-interface-compatible methods

## Checked and Executable Contracts

### Checked method contracts

Semantic analysis stores trait and method declarations in the shared nominal
catalog. A method contract contains its owning declaration, ordered parameters,
generic parameter identities and bounds, return type, and source declaration.
Function signatures own the checked constraint map, keyed by the parameter's
declaring owner and position. Signature validation, function-body environments,
call checking and the method catalog consume that map. Inline, `where`, and
inherited impl bounds are assembled once during signature analysis, before any
function body runs; method shadowing does not change the receiver's outer binder.
Semantic nominal types pair their declaration identity with ordered type
arguments; the type kind also participates in identity. Substitution retains the
declaration and recursively replaces arguments by their parameter owner/position.
Local impl headers and bounds resolve applied trait types with checked argument
arity. Executable interface values consume these same checked contracts.
An imported trait can be used in a bound or implemented locally. Its method
identities come from the defining module; after shared signatures are available,
the local implementation is checked against that module's trait contract.
Whole-program loading also checks the imported interface table against the
dependency's public ABI before execution.
Trait methods compare local generic binders by position after substituting
trait arguments and `Self`; binder spelling does not affect impl matching.
The same substitution applies to method bounds in the public interface table,
including type arguments nested inside applied trait constraints.
Semantic checking applies it to private trait implementations as well, before
any executable interface table is generated.
An applied generic trait can be an interface type when its methods meet the
interface rules; the trait's own type parameters do not count as method-local
generic parameters. Method-local arguments are checked only on static calls.
Local and imported interface annotations use these same contracts for argument
checking, Self substitution, and definition queries. Invalid parameter types retain
Error facts without discarding later parameters or unrelated declarations.

Two distinct bounds offering the same method name make an unqualified call
ambiguous (`E0112`); bound order never selects a winner.
Repeating the same bound does not create another candidate. Duplicate method
declarations within a trait or impl produce `E0111`.
Ambiguous calls have no selected method target and cannot enter code generation.

The runtime represents script-backed interface values as generation-checked
GC objects. Construction requires a verified implementation table and resolved
method slots; the object retains its concrete payload and required lexical type and
implementation evidence until collection. Forged, stale or foreign handles are
rejected. The method bindings follow trait declaration order regardless of implementation
source order, and ordinal lookup checks the exact applied interface identity.
Source calls on interface values use a verified trait method slot and enter the
current body of the receiver's checked implementation through the explicit frame
stack. Publication does not change the selected implementation identity or infer a
new trait implementation for an old receiver.
The construction entry accepts verified concrete implementation tables,
including generic Script impl instances and explicit closed Native impls. Native
impls use the same declaration and method-slot validation as script impls;
they do not introduce a second implementation-proof catalog or host bridge.

Verified bytecode can now allocate the same interface object with
`MakeInterface`, using an implementation table slot resolved from the typed IR
declaration identity and a pinned module slot. The source compiler emits this
instruction when a concrete expression is used where an interface is expected
and a unique implementation template is available. HIR records the selected
declaration and inferred arguments; IR lowering specializes that selection rather
than repeating name or implementation lookup. Whole-program verification
resolves imported implementations through the dependency graph.

An embedding path that already has a linked implementation can create and
retain such a value explicitly:

```rust,ignore
let interface = runtime.make_interface(&loaded_impl, table_index, &concrete_value)?;
let result = runtime.invoke_interface_method(&interface, &method_id, &[])?;
```

The root must remain alive while the host retains the value. The table index
belongs to `loaded_impl`; another runtime cannot use that linked module.
The invocation boundary checks concrete parameter and result ABI types,
including nominal script identity, before accepting an embedding call.

Concrete implementations defined in a dependency are visible to bound-call
resolution through the checked implementation catalog. Their methods link by
declaration identity and signature to the defining module. Multiple matching
concrete implementations reject the whole reachable closure during signature
checking, including when unused. Generic templates use the same conservative
overlap rule across modules as within one module; distinct concrete trait
applications stay independent. Reachable methods in generic dependency
implementations are specialized for the impl's ordered type arguments and
linked to the defining module by instance identity. Further trait extensions are
tracked in the [implementation roadmap](../implementation-roadmap.md).

### Generic Implementation Interface Instances

A conversion from an applied script type can select a generic impl template,
including inside a generic function whose receiver shape identifies that template:

```kagari
trait Reader { type Item; fn read(self) -> Self::Item; }
struct Holder<T> { val value: T }
impl<T> Reader for Holder<T> {
    type Item = T;
    fn read(self) -> Self::Item { self.value }
}
fn boxed<T>(value: Holder<T>) -> Reader<Item = T> { value }
fn main() -> i32 { boxed(Holder { value: 42 }).read() }
```

The caller's bounds must justify the selected impl's constraints. Concrete
instantiation rechecks those constraints; an unconstrained type parameter does
not prove a required bound. Method-local generics remain incompatible with
interface values.

The instance key is the impl declaration plus its ordered concrete arguments.
Repeated conversions reuse one table. Conversion makes all its interface methods
reachable, even if a particular caller only uses one method. Dependency-defined
instances and their method slots are emitted in the impl's owning module. Table
instances share the configurable generic-instantiation budget with functions and
aggregate layouts; there is no runtime method specialization.

Artifact metadata retains the generic template and the concrete arguments of each
linked table. Verification rejects duplicate instances, invalid arguments or
bounds, missing methods and slots pointing at another instance. Generic template
records with no arguments cannot be used as executable table slots. Runtime
construction checks the concrete receiver contract and pins the implementation
version using the existing interface object ownership model.

See [generic-interfaces.kgr](../../examples/syntax/generic-interfaces.kgr), which
returns `42` from both numeric and string interface instances.

### Host Associated Outputs and Interfaces

An executable [interface table](../../crates/kagari-exec/src/exec_types.rs)
carries the receiver, trait application, ordered inputs, associated type
bindings and methods. For a source trait the importer must resolve its
visible owner. A native binding cannot declare the trait or grant access
to private members. Each output is keyed by
its trait-owned member identity and has a portable `Ty`. Every declared output must appear
exactly once, even when no method is called. Signature analysis and artifact
verification check output bounds and substitute outputs, trait inputs and `Self`
into the full method contract. Host projections normalize at compile time. An
independently installed source-trait pin does not change these checked facts or
supply a compiler reference. Runtime validates the pin against the selected
executable closure before publication, as specified by
[Host trait admission](host-interop.md#interaction-with-traits).

A host receiver can satisfy a static generic bound or be converted to a fully
bound interface such as `Reader<Item = i32>`. The compiler emits a concrete
interface table and ordinary IR forwarding functions. Each forwarding function
calls the mapped host method through the normal verified host boundary; there is
no separate runtime dispatcher or runtime generic specialization. Loading checks
the mapping and forwarding code before execution. Host effects, installed bindings,
cancellation and call-scoped receiver borrowing remain enforced.

The interface payload may retain a registered durable `HostRoot`, whose registry
ownership, concrete type and schema are checked. Borrow tokens cannot be
retained in an interface. Boxing does not transfer ownership of the
underlying host object to the script GC. An embedding must explicitly root the
interface while retaining it. Interface objects retain checked implementation/type
evidence; ordinary method calls select current bodies. Admitted frames retain exact
code, and synchronous host reentry prevents publication until that scope ends.
Tuple method parameters and results validate any nested host roots as well.

See [host-interfaces.kgr](../../examples/host-interfaces.kgr) and run
`cargo run -p kagari --features stdlib --example host_interfaces` for artifact compilation
followed by runtime binding and static/dynamic calls returning `42`.

### Remaining Execution Work

Runtime downcasting remains separate work. Scalar associated constants and
type-parameterized GAT are implemented below.

### Trait Inheritance and Upcasting

`trait Child<T>: Parent<T> + Other` declares required parent contracts. Implementing
`Child` requires a separate implementation of each parent under the implementation's
bounds. It does not generate parent implementations or merge their declarations.
The import graph and the inheritance graph remain separate; cycles in inheritance
are rejected even when no method is called. Traversal is cancellable and bounded
to 64 declaration levels and 4,096 applied nodes.

Child bounds expose transitive parent methods and associated projections.
For example, `trait Child: Reader<Item = i32>` permits `T::Item` and
`<T as Reader>::Item` under `T: Child`, and permits `Self::Item` in child methods.
Static lookup combines compatible output equalities on paths to the same
parent declaration with the same positional arguments. For example, paths to
`Iterable<Item = i32>` and `Iterable<Item = i32, Iter = Cursor>` select one
`iter` and expose `Cursor` as `T::Iter`. Conflicting output equalities cannot
select a method by path order. Distinct declarations with the same member
name remain ambiguous.
An implementation defines only its own trait's associated outputs and methods.

A dynamic child interface must satisfy the interface compatibility rules for
every parent, including complete associated output bindings. Parent arguments
cannot depend on erased `Self`. A child whose parent has an unbound output can
still be used as a static bound; it cannot be used as an interface value.
Inherited output equality bindings currently belong in the parent clause;
binding an inherited output directly on a child type is not yet supported.

A parent may project an output of a bound input. Given
`trait Source<C: Iterable>: Iterable<Item = C::Item, Iter = C::Iter> {}`,
`Source<[i32]>` has the parent
`Iterable<Item = i32, Iter = core::array::ArrayCursor<i32>>`.
The same applied parent determines inherited calls, generic bound proofs,
iteration and upcasts. Opening that interface returns the concrete array cursor.

An expected parent type converts a child interface to a parent view. Calls to
inherited parent methods use that same view. Both views retain the same concrete
payload and original execution family. Parent method tables, including generic Script
instances and explicit closed Native impls, are compiled and verified before execution. There
is no runtime generic specialization. GC, rooted host retention, declared host access
and old-version calls use the existing interface ownership contracts.

See [trait-inheritance.kgr](../../examples/syntax/trait-inheritance.kgr), which
returns `42` through static calls, inherited projections and dynamic parent views.

### Default Methods

Omitting a method with a default inherits the trait’s implementation. An explicit
member with a matching substituted signature overrides it; a mismatch is an
error, not a request to fall back to the default. Required methods remain mandatory.
A default must be Script. An ordinary Native declaration must be closed at
its definition; even a static trait default with no written `Self` has an
implicit `Self` binder. A closed impl may supply an explicit Native method
with the matching signature. There is no final-method syntax or provider veto.
Every Script default body is checked in the trait’s own declaration context,
even if no impl uses it.

`self.method()` in a default body selects the concrete receiver's implementation,
including explicit overrides and parent implementations. Static calls,
concrete method calls and dynamic interface slots use the same selected body.
Static calls specialize generic impls and method-local generic defaults at compile
time. Dynamic calls use the checked slots of the applied interface table.
Erased `Self` in results remains incompatible with interfaces.
Ordinary associated outputs and lexical closures follow the usual type and
ownership rules.

The compiler reads the trait module's checked body and emits a concrete method
instance in the implementation module. Calls to private helpers keep their
original declaration identity; an identically named helper in the implementation
module does not change the default body. Debug locations and breakpoints retain
the original source module and span. No runtime default-method search, name
resolution or generic specialization is performed.

A generic Script default may call a private closed Native helper. Its argument
order follows the authored body. Source-free verification checks the materialized
Script body and its origin; linking checks any demanded Native helper separately
against the [installed contracts](standard-declarations.md#checked-executable-contracts).

See [default-methods.kgr](../../examples/syntax/default-methods.kgr), which returns
`42` through default and overridden static/dynamic calls.

## Standard protocol identities

The language protocols, including value/operator traits, Try/FromResidual for propagation and From for implicit identity/lossless conversion,
and Iterator/Iterable, are listed alongside the six optional collection interfaces in
[builtins](builtins.md). They use ordinary declaration identities, bounds and
static method resolution. Intrinsic implementations are compiler/runtime owned;
user definitions named Eq or Debug do not gain intrinsic behavior. Script Structs
and enums may [derive](#derived-implementations) PartialEq, Eq and Hash or
provide handwritten implementations under the [package orphan rule](#coherence-guidance).
Eq inherits PartialEq, which must hold under the Eq implementation's bounds.
Hash has no supertraits. HashMap keys and HashSet elements require both Eq and
Hash for the concrete type. There are no identity defaults or implicit user-enum
comparison. The [equality and hashing contract](value-semantics.md#equality-and-hashing)
defines conditional library implementations, member composition, custom key
callbacks and key stability.
Explicit equality, hashing and nominal formatting methods are checked,
specialized and linked through the ordinary static implementation path.
Among the reserved language protocols, an external Host receiver may explicitly
implement `From`, `Debug` and `Display`. This rule is about the receiver, not
whether the impl body is Script or Native. For example, in the package that owns
`host struct Player;`, `impl PartialEq for Player` is rejected. For an
ordinary opaque `native struct Token;`, its package may provide
`impl PartialEq for Token` with a matching `eq` method. Neither type gets `==` merely
from its declaration. Ordinary traits and [Host conversions](host-interop.md#host-conversions),
including `TryFrom`, follow their own contracts and the same package coherence rules.
Applied operator inputs and associated `Output` identities are checked before
static specialization and again when loading portable implementation metadata.
The [structural rules](#interface-compatibility-rules) govern every applied trait.
PartialEq is incompatible because of `other: Self`, and Eq inherits that restriction.
Debug, Display and Hash can become dynamic interfaces. Collection interfaces,
their parents and their explicit Iterable implementations follow the same
applied argument and output rules. No
reserved-role exclusion or name exemption changes eligibility. See
[collection interfaces](collection-access.md) for access and storage contracts.

For `operand?`, static resolution checks `A: Try` for the operand and
`R: FromResidual<A::Residual>` for the enclosing return type. The expression
has type `A::Output`. Only checked Core Option-to-Option and Result-to-Result
pairs with the standard projections use [direct propagation](builtins.md#propagation-protocols).
For example, `Result<T, E>` still requires `F: From<E>` to propagate into
`Result<U, F>`; only a non-identity conversion calls `From` on `Err`.
A custom `Try` or a custom `R` accepting `Result<!, E>` still uses the selected
protocol methods. Explicit calls use ordinary static dispatch on both source
and registered native carriers.
Clone, compound-assignment overrides and Error context are later extensions
over this shared identity and bound infrastructure.

### Indexed replacement

The reserved `index_set` role identifies exactly
[`core::ops::IndexSet<Key, Value>`](builtins.md#indexing-protocols). Its two
ordered parameters determine its sole parent `Index<Key, Output = Value>`
and its required method `fn index_set(self, key: Key, value: Value)` returning
unit. `Value` binds the parent's output; it is not a second associated type.
There is no write-only protocol or `IndexMut` loan.

For a protocol subscript, check `Index<K>` on the receiver and resolve its
`Output` to `V`. Replacement requires that same receiver to satisfy
`IndexSet<K, V>`. Select the full application, including when the receiver alone
does not determine a generic implementation's arguments. When several key
types are possible, declaration order cannot decide a literal's type. A method
named `set` or `index_set` alone grants no write, nor does an implementation
for a different key or value type.

A bound or interface `IndexSet<K, V>` provides both operations. The inherited
`Index<K, Output = V>` is the same requirement even when another parent such
as `Map<K, V>` also provides it. Upcasting to the read-only parent drops the
setter from the visible surface. Ordinary coherence, access and interface
checks apply; external Host receivers cannot implement either indexing role.
[Assignment](value-semantics.md#evaluation-and-assignment) uses the existing
numeric operations, not an overload of compound assignment.

## Unified callable protocol

`core::ops::Fn<Args>` has an associated `Output` and
`fn call(self, args: Args) -> Self::Output`. The standard prelude re-exports it.
Values of type `fn(...) -> R`, including closures, automatically implement it for
their parameter tuple and result. User types may implement it with the ordinary
`impl Fn<(T,)> for Receiver` syntax when `Fn` is in scope.

In a trait reference, `Fn(A, B) -> R` abbreviates
`Fn<(A, B), Output = R>`. Zero arguments use `()`, a single argument uses `(A,)`,
and an omitted arrow means `Output = ()`. The shorthand resolves the standard
trait identity, including qualified paths and import aliases. It does not add a
new function-value type: stored callbacks still use `fn(A, B) -> R`.

```kgr
fn apply<T, R, F: Fn(T) -> R>(value: T, f: F) -> R { f(value) }
fn main() -> i32 { apply(21, |x| x * 2) }
```

The bound supplies contextual closure parameter types and participates in result
inference. A callable generic parameter or object supports `f(arguments)`; an
explicit `f.call((arguments,))` uses the same protocol. The receiver is evaluated
once before the arguments, which are also evaluated once from left to right.
Ambiguous callable implementations require an explicit trait method selection.

A compatible callable object can be passed, assigned, or returned where a
`fn(...) -> R` value is expected. The compiler captures the receiver in an ordinary
closure adapter; it does not copy the object. Captured objects remain GC roots as
long as the callback is reachable. Existing standard-library callback parameters
therefore accept these objects as well as functions and closures.

`Fn` allows mutation through shared references, including stateful captured
variables. It does not imply purity, reentrancy, cross-thread safety, consumption,
or a promise about the number of calls. There are no `FnMut` or `FnOnce` protocols.
Calling or adapting a callable retains ordinary trap, cancellation and resource-cleanup
behavior. Generic callable constraints reuse specialization; function values retain
indirect closure dispatch. No inlining guarantee is part of this contract.

## Async callable contract

Implemented for functions and explicit async closures. The
[async executable contracts](../async-execution-design.md#executable-contracts)
define the checked handoff.

Async callables expose synchronous `Fn(A) -> Future<T>` factory behavior.
Invocation allocates a fresh cold Future; the private resume body produces T.
Existing generic Fn selection is reused without AsyncFn, FnOnce or automatic
flattening. Synchronous predicates/comparators do not accept Future-valued results.
