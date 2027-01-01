# Kagari Syntax Specification

This document defines the initial surface syntax for Kagari.
It is intended to serve as the language-facing specification, independent from any specific parser implementation.

The syntax follows these design constraints:

- Rust-inspired surface syntax where that improves familiarity
- No direct reproduction of Rust's lifetime or borrow system
- a compact grammar that can be extended without changing established source forms

Rust is the default reference for punctuation and grouping where Kagari has the
same source construct. Deliberate differences include `val`/`var` bindings,
fixed-length `[T]` arrays whose runtime length is not part of the type, and the absence of Rust borrow
and lifetime syntax. Rust spelling alone does not add an unsupported Kagari type
or runtime behavior.

Rules outside the stated scope are defined by the companion specifications for the relevant language subsystem.

## Scope

This document covers:

- notation used in the grammar
- lexical structure at a high level
- item, type, statement, and expression grammar
- semantic constraints that are not fully expressible in EBNF

This document does not define:

- full pattern matching semantics
- trait system and trait impls
- macro systems
- async scheduling and coroutine runtime behavior
- full generic constraints
- module resolution semantics
- the final const evaluation rules

Trait-system rules are defined separately in [traits.md](traits.md).
Reflection rules are defined separately in [reflection.md](reflection.md).
Security rules are defined separately in [security.md](security.md).
Host interop rules are defined separately in [host-interop.md](host-interop.md).
Runtime model rules are defined separately in [runtime.md](runtime.md).
Execution model rules are defined separately in [execution.md](execution.md).
Module execution rules are defined separately in [modules.md](modules.md).

The executable subset currently includes field shorthand, remainder, inherent
method calls, tuple/struct/enum destructuring, `for` over values that satisfy the
`Iterable` protocol, and `loop` expressions with `break` values.
Structural modification through aliases invalidates existing collection cursors;
the next source read traps. Closures use lexical capture; `var` captures share a GC-managed
cell, and `val` captures copy the value under the ordinary value model.
Function types use `fn(T, ...) -> R`. Omitting `-> R` means `-> ()`.

## Grammar Notation

This specification uses an EBNF-style notation with the following conventions:

- terminals are written in double quotes, such as `"fn"` and `"return"`
- nonterminals are written as bare identifiers, such as `expr` and `function_decl`
- `A ::= B` means "A is defined as B"
- `|` separates alternatives
- `(...)` groups terms
- `?` means zero or one occurrence
- `*` means zero or more occurrences
- `+` means one or more occurrences

Example:

```ebnf
param_list ::= param ("," param)* (",")? ;
```

The notation above means that a parameter list contains one parameter, followed by zero or more comma-plus-parameter repetitions, with an optional trailing comma.

## Lexical Structure

The lexical rules below define the source token classes used by the grammar.

### Whitespace and Comments

Whitespace separates tokens but is otherwise insignificant except where needed to avoid token merging.

The language supports:

- line comments
- block comments

The comment token forms are defined in the comments section below.

### Identifiers

```ebnf
IDENT ::= IDENT_START IDENT_CONTINUE* ;
```

`IDENT_START` is an ASCII letter or `_`; `IDENT_CONTINUE` additionally accepts
ASCII digits. Unicode identifiers are not part of the current source grammar.
An unsupported Unicode scalar is one unknown token spanning all of its UTF-8
bytes. The lossless CST keeps the token and analysis reports a diagnostic; the
parser must never slice through a code point during recovery.

### Keywords

The following keywords are reserved:

- `as`
- `async`
- `await`
- `break`
- `const`
- `continue`
- `crate`
- `else`
- `enum`
- `false`
- `fn`
- `for`
- `trait`
- `if`
- `impl`
- `in`
- `loop`
- `match`
- `mod`
- `native`
- `pub`
- `return`
- `self`
- `Self`
- `static`
- `struct`
- `super`
- `true`
- `use`
- `val`
- `var`
- `type`
- `where`
- `while`

`Self` is reserved for the contextual self type, as in `fn make() -> Self` or
`Self::Item`. It cannot name a user declaration or binding (`struct Self {}` and
`fn f<Self>()` are invalid). The same restriction applies to names supplied by
structured declarations. `Self` may start a type path, or a qualified path such
as `Self::Item` in an expression or pattern. It is not a `use` path root or an
ordinary segment (`api::Self` is invalid). Lowercase `self` is unchanged.

`host` is an ordinary identifier except in the item modifier position directly
before `struct`, where it introduces a [Host declaration](#native-declarations).
For example, `host struct Player;` declares a Host type named `Player`, but
`struct host {}`, `native struct host;`, and `fn score(host: Player)` use `host`
as a name.

### Literals

The grammar uses the following literal token classes:

- `INTEGER`
- `FLOAT`
- `CHAR`
- `BYTE_CHAR`
- `STRING` (cooked or raw text without interpolation holes)
- `BYTE_STRING` (cooked or raw bytes)

Cooked strings with holes use the `interpolated_string` expression production
below rather than the literal-only `STRING` token class.

#### Integer Literals

Integer literals include:

- decimal integers, such as `0`, `7`, `123`
- binary integers, such as `0b1010`
- octal integers, such as `0o755`
- hexadecimal integers, such as `0xff`
- `_` as a visual separator between digits

Integer suffixes select an existing primitive integer type: `i8`, `i16`, `i32`,
`i64`, `u8`, `u16`, `u32`, or `u64`. Examples include `1u8`,
`255_u8`, and `0xffu8`. Unsuffixed integers use the surrounding body constraints
and fall back to `i32` only after inference stabilizes. Suffixes do not authorize
implicit conversions. Values outside the selected type's range are compile errors.
Unary negative literals are checked as signed values, so `-128i8` is valid but
`128i8` and `-129i8` are not. Unsigned types do not support unary negation.
Integer widths are fixed on every target; `u64` retains its full unsigned 64-bit
range. There are no machine-width integer types or compatibility aliases:
`isize` and `usize` are not builtin types, and their literal suffixes are invalid.
A valid integer is not necessarily a valid index or allocation size; see
[machine and resource boundaries](runtime.md#machine-and-resource-boundaries).

#### Floating-Point Literals

Floating-point literals include:

- `1.0`
- `0.5`
- `10e3`
- `6.02e23`

Underscore separators are allowed in the digit sequences.

The `f32` and `f64` suffixes select precision explicitly, including forms such as
`1f64` and `1.25_f32`. Unsuffixed floating-point literals use contextual precision
and otherwise default to `f64`. Parsing rounds the original decimal text directly
to the selected precision. A literal outside that type's finite range is rejected.

#### Character Literals

Single-quoted literals have the exact type `char`, independent of numeric inference.
They decode to exactly one [Unicode scalar](builtins.md#character-scalar): `'a'`,
`'🙂'` and `'\0'` are valid; `''`, `'ab'` and a base letter plus a combining mark
inside one literal are errors. There is no interpolation or grapheme clustering.

Supported escapes are `\'`, `\"`, `\\`, `\n`, `\r`, `\t`, `\0`, ASCII `\xNN`
(exactly two hexadecimal digits, value 00-7F), and `\u{...}`. A Unicode escape
contains one to six hexadecimal digits; underscores may occur only after a digit,
including after the final digit, and do not count toward the digit limit.
For example, `'\u{10_FF_FF_}'` is valid. Surrogates, values above U+10FFFF, unknown
escapes, leading underscores and more than six hex digits are errors. Direct LF,
CR and TAB are forbidden; use escapes for those values. An apostrophe or backslash
must be escaped. Character literals do not span physical source lines.

#### String Literals

Cooked `"..."` and raw `r"..."` / `r#"..."#` literals produce `String` values.
Cooked strings support `\'`, `\"`, `\\`, `\n`, `\r`, `\t`, `\0`, ASCII `\xNN`
(exactly two hexadecimal digits, value 00-7F) and `\u{...}` with the same scalar,
digit and underscore rules as [character literals](#character-literals).
Unknown escapes are errors. Ordinary cooked strings also support
[identifier-only interpolation](#interpolated-strings); literal braces must be
written `{{` and `}}` or produced by an escape such as `\u{7B}`.

Raw strings allow zero through 255 hashes between `r` and the opening quote.
They close at a quote followed by the matching number of hashes; additional
hashes belong to subsequent source tokens. Raw content has no escapes,
interpolation or brace doubling: `r"\n {name}"` contains a backslash, `n`, a
space and the literal text `{name}`. Use hashes to include quotes:

```kgr
val json = r#"{"name":"Kagari","template":"{name}"}"#;
val braces = "Literal {{ and }}";
```

Both cooked and raw strings may span physical source lines. Initial/final
newlines and indentation are retained, with no automatic dedent. Source CRLF is
normalized to LF in the decoded value without rewriting source text or spans;
standalone CR in literal text is rejected. In cooked strings, backslash directly
followed by LF or CRLF removes that line break and all following ASCII spaces,
tabs, LF and CR up to the next non-whitespace character. Raw strings do not
process continuations. A `\n` escape produces a newline without removing
following whitespace.

```kgr
val message = "first
  second";
val joined = "left\
    right";
// message is "first\n  second"; joined is "leftright".
```

No-hole cooked/raw strings remain literals in patterns and other existing
literal-only positions. Interpolation does not enable runtime formatting in
attributes or constant evaluation. Integer String indexing and implicit String
iteration are not provided. Use [explicit String traversal](builtins.md#explicit-string-traversal):
`chars` yields `char`, `char_indices` yields `(u64, char)` with UTF-8 byte offsets,
and `bytes` yields `u8`.

#### Byte Literals

A byte character such as `b'A'` has the exact type `u8`, independent of numeric
inference. It decodes to exactly one byte, not a Unicode `char`. Empty and
multiple-byte characters are errors. Direct non-ASCII text, LF, CR and TAB are
forbidden in byte characters; escapes can express the control bytes. Apostrophes
and backslashes must be escaped.

Cooked byte characters and `b"..."` byte strings support `\'`, `\"`, `\\`, `\n`,
`\r`, `\t`, `\0` and `\xNN` with exactly two hexadecimal digits covering 00-FF.
Unicode `\u{...}` escapes and unknown escapes are errors. Unescaped content must
be ASCII: `b"café"` is invalid, not an implicit UTF-8 encoding. Escaped arbitrary
bytes, including NUL and FF, do not undergo UTF-8 validation.

Raw byte strings use `br"..."` or `br#"..."#`, with zero through 255 hashes and
the same closing-delimiter rules as [raw strings](#string-literals). Their source
content must also be ASCII. Backslashes remain literal: `br"\xFF"` contains four
ASCII bytes, not FF. Neither cooked nor raw byte strings interpolate or collapse
doubled braces; `b"{name}{{}}"` contains those exact ASCII bytes. The `rb` prefix
is not supported.

Cooked and raw byte strings share the [String multiline rules](#string-literals):
retain indentation and initial/final newlines, normalize source CRLF to LF and
reject standalone CR outside continuation whitespace. Cooked backslash-LF/CRLF
continuations remove the line break
and following ASCII spaces, tabs, LF and CR; raw byte strings retain backslashes
and line breaks. There is no automatic dedent.

Each evaluation constructs a fresh mutable fixed-length `[u8]`, including empty
`b""` and `br""`. Length is not part of the type. Copying, passing or returning
an existing array retains its ordinary shared identity; evaluating the same literal
again does not. For example:

```kgr
fn packet() -> [u8] { b"AB\0\xFF" }
val first = packet();
val alias = first;
val second = packet();
alias[0] = b'Z';
// first contains Z, B, NUL, FF; second still contains A, B, NUL, FF.
```

Byte characters follow existing `u8` scalar constant and pattern rules. Byte
strings retain ordinary array constant/pattern restrictions; literal spelling does
not make mutable arrays scalar constants or literal patterns. They introduce no
new buffer type, implicit String conversion or String traversal API.

#### Literal design references

The lexical model follows the [Rust 1.90 Reference: tokens](https://doc.rust-lang.org/1.90.0/reference/tokens.html)
for character/byte validity, hexadecimal and Unicode escapes, raw delimiters,
CRLF normalization and cooked continuations. Kagari adopts those lexical rules,
not Rust borrowing or array-length types: text literals produce managed `String`
values, and byte strings construct fresh mutable `[u8]` arrays rather than borrowed
immutable byte slices. Source byte spans remain unchanged when decoding CRLF.
Cooked text additionally uses Kagari's [identifier-only interpolation](#interpolated-strings).

### Comments

The language reserves the following comment forms:

- line comments beginning with `//`
- block comments delimited by `/*` and `*/`; nested block comments are allowed

### Operators and Delimiters

The following token families are part of the source syntax:

- arithmetic operators: `+`, `-`, `*`, `/`, `%`
- logical operators: `!`, `&&`, `||`
- comparison operators: `==`, `!=`, `===`, `!==`, `<`, `<=`, `>`, `>=`
- bitwise and shift operators: `!`, `&`, `|`, `^`, `<<`, `>>`
- assignment operators: `=`, `+=`, `-=`, `*=`, `/=`, `%=`, `&=`, `|=`, `^=`, `<<=`, `>>=`
- range operators: `..`, `..=`
- path and member operators: `::`, `.`
- function and match arrows: `->`, `=>`
- outer attributes: `#[...]`
- delimiters: `(`, `)`, `{`, `}`, `[`, `]`, `,`, `:`, `;`, `|`

## Grammar

### Module Structure

```ebnf
module          ::= item* EOF ;

item            ::= attribute* item_decl ;

item_decl       ::= use_decl
                  | module_decl
                  | function_item
                  | const_item
                  | static_item
                  | struct_item
                  | enum_item
                  | type_alias_item
                  | native_or_host_struct_item
                  | trait_item
                  | impl_block ;

function_item   ::= visibility? function_decl ;

const_item      ::= visibility? "const" IDENT type_annotation? "=" expr ";" ;

static_item     ::= visibility? "static" ("val" | "var") IDENT type_annotation "=" expr ";" ;

struct_item     ::= visibility? struct_decl ;

enum_item       ::= visibility? enum_decl ;

visibility      ::= "pub" ("(" ("super" | "crate") ")")? ;

attribute       ::= "#" "[" path (attribute_args | "=" attribute_value)? "]" ;

attribute_args  ::= "(" attribute_arg_list? ")" ;

attribute_arg_list
                ::= attribute_arg ("," attribute_arg)* (",")? ;

attribute_arg   ::= IDENT "=" attribute_value
                  | attribute_value ;

attribute_value ::= scalar_literal
                  | path
                  | "[" attribute_arg_list? "]" ;
```

Notes:

- `const` is the syntax for compile-time immutable values.
- `static val` and `static var` declare [persistent storage](modules.md#persistent-module-statics).
  Each requires one identifier, an explicit closed type valid for durable
  storage and an initializer. Destructuring, omitted initializers, associated,
  generic and thread-local static declarations are unsupported. The initializer
  is checked even when unused and runs lazily on access. See
  [function-local statics](modules.md#function-local-statics) for lexical
  visibility, owner restrictions and sharing across generic applications.
- attributes provide the extensibility point for features such as reflection and tooling annotations
- `#[lang = "role"]` binds a reserved language role only on the canonical owning
  module's trait declaration. Common HIR checking rejects unknown, duplicate,
  missing, malformed or wrongly owned roles and independently checks visibility,
  binders, parents and required member shapes; installed Rust bindings are irrelevant.
- Only outer `#[...]` attributes are supported. The legacy `@...` form and
  inner `#![...]` attributes are rejected. This syntax does not introduce macros.
- Every qualified attribute path is preserved as
  structured metadata with source locations. The first path segment names
  the tool and the remaining segments name an operation within that tool.
  For example, `#[codec::rename("x")]` and `#[editor::panel::hidden]` can
  annotate the same field. Attribute names require no registration or
  imports. They do not resolve as module paths or grant runtime access.
- The frontend checks syntax even when no tool consumes the attribute.
  Each tool interprets its own names, arguments and targets. Only an exact
  name can select a built-in behavior. For example, `#[codec::derive(Hash)]`
  requests no implementation. The [linter](toolchain-tools.md#configuration-and-precedence)
  interprets only bare `allow`, `warn`, `deny` and `expect`. Qualified
  names such as `rpc::allow` and `tool::allow` have no lint effect.
  Invalid lint policy never suppresses required diagnostics.
  [Built-in derive](#built-in-derive) supplies standard trait implementations.
  `#[reflect]` is reserved and diagnosed until its behavior is implemented.
  Legacy `#[requires]` and `#[profile]` remain rejected; they do not establish
  runtime permissions. Other unqualified names, including `meta`, are diagnosed as unknown.
- `pub`, `pub(super)` and `pub(crate)` are the explicit visibility markers in the source syntax
- unmarked declarations are private in their containing scope
- public top-level items form the module's public interface
- `pub(super)` makes an item available to the parent module tree; `pub(crate)` makes it available throughout the current package. `pub(in path)` remains unsupported

#### Built-in derive

A Script struct or enum can have one outer `#[derive(...)]` list, including
on generic and empty declarations. Invalid requests report `E0063`.

```kagari
#[derive(Debug, PartialEq, Eq, Hash)]
struct PlayerKey {
    val server: i32,
    val id: i64,
}

#[derive(Debug, Hash,)]
enum Event<T> { Idle, Move(T, T), Hit { id: T } }
```

The list must contain at least one unqualified name from `Debug`, `PartialEq`,
`Eq` and `Hash`. Order is immaterial and a trailing comma is allowed. Duplicate
lists or names, unsupported names, qualified paths, literals, named arguments
and nested lists are errors. An invalid request list supplies no implementations.
No other target is eligible, including fields, variants, aliases, traits, impls,
functions, Host handles and Native types.

These names select the [Core protocols](traits.md#standard-protocol-identities)
directly, even if a local trait or import alias has the same name. Method calls
still follow ordinary scope and selection rules. See the
[implementation requirements](traits.md#derived-implementations).

### Functions

```ebnf
function_decl   ::= ("async")? "fn" IDENT generic_param_clause? "(" param_list? ")" return_type? where_clause? block ;

generic_param_clause
                ::= "<" generic_param ("," generic_param)* (",")? ">" ;

generic_param   ::= IDENT (":" type_bound_list)? ;

type_bound_list ::= type_bound ("+" type_bound)* ;

type_bound      ::= trait_ref ;

param_list      ::= param ("," param)* (",")? ;

param           ::= IDENT ":" type ;

return_type     ::= "->" type ;
```

Notes:

- `x: T` is an ordinary parameter.
- parameters are local bindings and cannot be rebound.
- functions may declare generic parameters and a trailing `where` clause.
- trait bounds may use parameterized trait references such as `From<String>`

A block-local or module-level Script function can be stored, passed or
returned by name, including through an import alias. A saved function value
uses the [current implementation](module-activation.md#live-installations-and-call-selection)
of its resolved declaration. Generic functions require a concrete specialization
from explicit arguments or an expected function type. Native declarations,
associated functions and methods cannot be used as bare function values.

```text
fn identity<T>(x: T) -> T { x }
fn consume(f: fn(i32)) { f(42); }
fn visit(x: i32) {}

fn example() {
    consume(visit);
    val f = identity::<i32>;
    val g: fn(i32) -> i32 = identity;
}
```

### Transparent Type Aliases

A module-level `type` declaration with a target introduces a transparent synonym,
not a new nominal type:

```ebnf
type_alias_item ::= visibility? "type" IDENT generic_param_clause?
                    (where_clause "=" type | "=" type where_clause?) ";" ;
```

The target and terminating semicolon are required. Generic parameters support the
same inline bounds as other generic declarations. At most one `where` clause is
allowed, either before `=` or after the target; two clauses are rejected. These
forms express the same bound:

```text
type Checked<T: Eq> = [T];
type Before<T> where T: Eq = [T];
type After<T> = [T] where T: Eq;
```

Aliases may name valid scalar, aggregate, tuple, array, function and interface
value types, including generic applications and associated projections under the
required bounds. They do not introduce a new value conversion, allocation,
wrapper or runtime type identity. For example, `type Count = i32;` and
`type Values<T> = [T];` make `Count` interchangeable with `i32` and `Values<i32>`
with `[i32]` under the ordinary type/value rules.

The target and bounds are resolved in the alias declaration's module and generic
scope, not re-resolved where an alias is imported or used. Applications substitute
exactly the declared number of arguments into that checked target. Forward
references are permitted. Invalid targets, unresolved names, inference placeholders,
wrong arity and unsatisfied bounds are errors even in unused alias declarations.
Direct, indirect and argument-growing recursive aliases are rejected rather than
creating recursive nominal types. Expansion is cancellation-aware and has compiler
resource limits: at most 64 alias declarations along a dependency chain, 4096 nodes
in an expanded type and 64 type-nesting steps (root depth zero). A 64-declaration
chain is accepted and a 65-declaration chain rejected independently of declaration
order. These limits bound compiler work; they do not introduce nominal identity
or change which type an alias denotes.

Node accounting counts the substituted result, not both a replaced parameter and
its replacement, and does not sum intermediate expansions as retained output.
For `type Identity<T> = T;`, applying `Identity<Big>` to a valid 4095-node `Big`
remains within the node limit. Composite types share a retained-node budget checked
before sibling materialization; bound substitutions are also preflighted so an
erased result cannot conceal unbounded obligations. Exhaustion rejects the
declaration/application instead of leaving a partially normalized type available
to code generation.

Aliases to structs support the ordinary named-field constructor syntax. Generic
alias constructors require explicit alias arguments; arguments are not inferred
from fields or the expected result. Closed aliases require no arguments and retain
the target application for construction, enum variants and associated-function
paths:

```text
struct Cell<T> { val value: T }
impl<T> Cell<T> {
    fn make(value: T) -> Cell<T> { Cell { value: value } }
}
type Cells<T> = Cell<T>;
type IntCell = Cells<i32>;
fn example() -> Cell<i32> {
    val first = Cells<i32> { value: 1 };
    val second = IntCell { value: 2 };
    IntCell::make(first.value + second.value)
}
```

`Cells { value: 1 }` is rejected for missing alias arguments.
`IntCell::make(true)` is rejected: the closed alias fixes `T` to `i32`; associated
lookup cannot re-infer `Cell<bool>`. Open generic alias associated-function
inference is not supported. Aliases do not change field/member visibility or grant
new constructor capabilities to a Native target. Closed struct/enum alias
patterns likewise preserve their fixed arguments; generic-alias patterns are not
supported. A closed alias to `Cell<i32>` cannot match a `Cell<bool>` merely because
both use the same nominal struct declaration.

These are module declarations, not local aliases, associated-type definitions or
trait aliases. `type` is used for aliases and associated types, not for nominal
struct declarations. Transparent aliases reject `builtin_type` and `lang`
attributes; those attributes cannot discard the target or grant it a new Native
identity. `native` is a reserved keyword, not an attribute
name or an ordinary identifier. Aliases accept lint controls and qualified tool
attributes under the ordinary attribute rules. Rust-side registration aliases are
not this source-language feature. See [module alias names and visibility](modules.md#transparent-alias-names)
and [enforced alias bounds and interface values](traits.md#type-alias-bounds-and-interface-values).

### Native Declarations

```ebnf
native_or_host_struct_item
                 ::= visibility? ("native" | "host") "struct" IDENT generic_param_clause?
                     (":" type_bound_list)? where_clause? (";" | "{" field_list? "}") ;
```

`native struct` declares a managed native type; `host struct` declares a handle
to externally owned state. An unmodified `struct` declares a Script-managed type.

The parser accepts a generic parameter clause, `:` bounds and a `where` clause,
each optional, on either form. End the declaration with `;` or a braced field list.
Parsing a generic header does not authorize a provider. Declaration analysis
rejects type parameters on ordinary Native and Host types, even if unused.
Only [canonical language contracts](standard-declarations.md#language-owned-contracts)
can have the reserved generic Native shapes. A Host declaration with bounds
can pass declaration analysis and still fail [provider projection](standard-declarations.md#source-visible-declarations-and-executable-evidence).

```text
pub native struct Counter {
    pub val label: String,
    pub var count: i32,
}

pub host struct Player {
    pub val score: i32,
}

fn score(host: Player) -> i32 {
    host.score
}

impl Counter {
    pub native fn new() -> Counter;
    pub native fn read(self) -> i32;
}
```

Native functions and methods end in a semicolon, not a Script body. Ordinary
[provider declarations](standard-declarations.md#closed-provider-declarations)
must be closed, including the enclosing impl. For example, a Native method in
`impl Box<i32>` can be closed; one in `impl<T> Box<T>` is not, even if it is
static and its signature never mentions `T`. Script functions and impls may
still introduce type parameters.

Both `native struct` and `host struct` fields reuse ordinary field syntax,
including visibility, `val`/`var`, attributes and type references. Struct
literals cannot construct either kind of value; construction belongs to its
provider. For example, `host.score` reads a declared field, but
`Player { score: 0 }` cannot create a handle. Structured registrations and
ordinary source use the same type checks. A checked declaration alone installs
no callback, storage or field adapter; [executable admission](standard-declarations.md#source-visible-declarations-and-executable-evidence)
requires the Host schema from registration.

In a trait, `fn f(self);` is required and `fn f(self) { ... }` supplies a Script
default. A Native trait default parses but fails declaration checking because
even a static trait member inherits open `Self`. An impl may inherit the Script
default or supply a compatible Script or closed Native member. There is no
`final` modifier. Host argument passing and storage access are binding contracts,
not part of either declaration's syntax or of its uses. See [default methods](traits.md#default-methods).

### Modules and Imports

```ebnf
module_decl     ::= visibility? "mod" IDENT (";" | module_block) ;

module_block    ::= "{" item* "}" ;

use_decl        ::= visibility? "use" use_tree ";" ;

use_tree        ::= use_path use_tail?
                  | "{" use_tree_list? "}" ;

use_tail        ::= "as" IDENT
                  | "::" "*"
                  | "::" "{" use_tree_list? "}" ;

use_tree_list   ::= use_tree ("," use_tree)* (",")? ;

use_path        ::= path_segment ("::" path_segment)* ;
```

Notes:

- `mod name;` declares a module through external loading rules defined elsewhere.
- `mod name { ... }` declares an inline module body.
- `use` supports aliasing, globs, and grouped import trees. `use extension as _;`
  references the resolved package without binding a local name; its impls can
  participate even if no item is imported. A manifest alias alone has no such
  effect. See [package participation](packages.md#checking-and-host-entries).
- A package alias in the importing package's scope can be used in a qualified
  path, such as `core::hash::Hash`, without a `use`. A package ID alone does not
  create an alias. The same scope optionally selects the implicit prelude by
  module identity; this selection is independent of aliases and source origin.
  The explicit `std::prelude` inventory is defined in [builtins](builtins.md#namespaces-and-prelude).
  Standard modules, native functions, traits and enum variants follow ordinary
  resolution, visibility and shadowing in independent Type and Value spaces. A local
  binding or explicit import takes precedence over an implicit name in its own
  space; ambiguous explicit imports remain errors. Named imports bind both available
  categories. Path prefixes select Type; terminals use their syntactic category.
  See [modules](modules.md) for the category table and conflict rules.
  Neither an import scope nor a parsed `native` declaration installs a binding;
  see [standard declarations](standard-declarations.md).
- An inline body creates a child module under the declaring module identity.
  Its public declarations can be reached through qualified paths; child source
  ranges retain their position in the physical file.
- A wildcard import expands the target module's public members, including
  members exposed by `pub use`. Local declarations and explicit imports take
  precedence. Conflicting wildcard members are diagnosed. A wildcard target
  must be a module, with the specified installed `Ordering` variant namespace
  also supporting `use std::cmp::Ordering::*` (including an imported type alias).
  Relative import roots `self`, `super`, and `crate` resolve
  against the containing module.

### Structs and Enums

```ebnf
struct_decl     ::= "value"? "struct" IDENT generic_param_clause? where_clause? (";" | "{" field_list? "}") ;

field_list      ::= field ("," field)* (",")? ;

field           ::= attribute* visibility? field_binding IDENT ":" type ;

field_binding   ::= "val"
                  | "var" ;

enum_decl       ::= "enum" IDENT generic_param_clause? where_clause? "{" variant_list? "}" ;

variant_list    ::= variant ("," variant)* (",")? ;

variant         ::= attribute* IDENT
                  | attribute* IDENT "(" type_list? ")"
                  | attribute* IDENT "{" payload_field_list? "}" ;

payload_field_list ::= payload_field ("," payload_field)* (",")? ;
payload_field   ::= IDENT ":" type ;

type_list       ::= type ("," type)* (",")? ;
```

Outer attributes before a unit, positional or named variant belong to
that variant alone. As on struct fields, the frontend preserves their
order, arguments and source locations. For example, a generator can read
`#[codec::rename("failure")] Failed { code: i32 }` without changing the
constructor name or the pattern `Response::Failed { code }`. Payload
elements and labels cannot carry attributes. Item-only controls such as
`derive`, `test` and `cfg(test)` are invalid on a variant.

#### Unit-like Script structs

A real `;` in place of the field list declares a unit-like struct. This is
independent of `value`. Missing syntax, empty braces and provider declarations
never introduce this [Value binding](modules.md).

```text
struct Token;
value struct Tag<T>;
fn example() {
    val a = Token;
    val b = Token {};
    val c: Tag<i32> = Tag;
    val d = Tag::<i32>;
    val e: Tag<i32> = Tag::<_>;
}
```

The selected Value path constructs the exact declared type. Ordinary struct
inference, arity and bounds apply; unresolved arguments are errors. An explicit
`::<...>` supplies the full positional list. Only the arguments use Type lookup.
`Tag<i32> {}` is still a Type literal; bare `Tag<i32>` is not a new expression.
`Token { ..a }` follows ordinary update rules. `Token()` is `(Token)()`:
construct once and apply the [callable protocol](traits.md#unified-callable-protocol).
Without `Fn<()>`, use `Token` instead.

In every pattern, including declaration leaves and field shorthand, a visible
unit constructor wins wherever a bare unit variant would. Qualified paths
are explicit patterns. The selected constructor must match the scrutinee's
nominal type with its inferred arguments. It is irrefutable on that type,
binds nothing and performs no construction or comparison. A mismatch is not
a binder. Neither `Token()` nor explicit `Tag::<bool>` is a unit pattern.
For `struct Box { val Token: Token }`, `match b { Box { Token } => Token }`
returns a fresh object; `Box { Token: t } => t` returns the stored object.
Use `val Box { Token: t } = b;` to bind that object in a declaration.

In an ordinary `val`/`var` without `else` or in `for`, a unit struct
constructor pattern must be explicit, even in a tuple, alternative or field
shorthand. `val Token = t;` and `for Token in xs {}` would silently bind
nothing. Use a fresh name to retain the value, `_` to discard it, or a
qualified pattern such as `self::Token` to match the constructor. A braced
`Token {}` pattern uses Type lookup. This restriction does not apply to
`match`, binding conditions or a declaration with `else`.

#### Value structs

In a Script declaration, contextual `value` can appear immediately before
`struct`, after attributes and visibility. It remains an identifier in
other contexts. Neither `native` nor `host` can combine with this modifier.
The parser retains field bindings for recovery. Reject each `var` at its
modifier, even in an unused generic declaration.

```text
#[derive(Debug, PartialEq, Eq, Hash)]
pub value struct PlayerId { pub val value: u64 }
value struct Point { val x: i32, val y: i32 }
value struct View<T> { val data: [T] }
```

Both struct forms occupy the same declaration namespace. The category
applies to every instantiation. Aliases preserve it. The same bounds,
visibility, named construction, update, pattern, method and derive rules
apply. Field shape grants no conversion. See [snapshots](value-semantics.md#value-struct-snapshots)
and the [runnable replacement example](../../examples/syntax/value-struct.kgr).

Reject mandatory containment cycles through value fields and tuples.
Follow expanded aliases, resolved associated outputs and parameters
actually stored on those paths. Check unresolved outputs when applied.
For `Wrap<T> { val x: T }`, nesting `Wrap<Wrap<i32>>` is finite.
A required field `next: Grow<[T]>` in value declaration `Grow<T>`
recurs regardless of argument growth. An empty phantom wrapper,
ordinary object, array or enum boundary ends this containment walk.
Recursive enums retain their existing rules. Termination of executable
specialization, including all phantom arguments, is a separate requirement.
An empty value has one possible value. A required field of type `!`
makes the containing value uninhabited.

### Traits

```ebnf
trait_item      ::= visibility? trait_decl ;

trait_decl      ::= "trait" IDENT generic_param_clause? supertrait_clause? where_clause? "{" trait_member* "}" ;

supertrait_clause ::= ":" type_bound_list ;

trait_member    ::= attribute* (trait_method | associated_type_decl | associated_const_decl) ;
trait_method    ::= "native" method_sig ";" | method_sig (";" | block) ;
associated_type_decl ::= "type" IDENT generic_param_clause? (":" type_bound_list)? where_clause? ";" ;
associated_const_decl ::= "const" IDENT ":" type ("=" expr)? ";" ;

method_sig      ::= ("async")? "fn" IDENT generic_param_clause? "(" method_param_list? ")" return_type? where_clause? ;
```

Notes:

- trait members are methods, associated types and scalar associated constants
- attributes on trait members are the intended hook for future reflection or security-related metadata

### Binding and Field Writeability

Kagari uses `val` and `var` for local bindings and struct fields.

`val` declares a slot that cannot be rebound after initialization.
`var` declares a slot that may be rebound or assigned after initialization.

Example:

```kagari
struct PlayerInfo {
    val id: PlayerId,
    var level: i32,
    pub var title: String,
}
```

Rules:

- `val x = ...` declares a local binding that cannot be rebound
- `var x = ...` declares a local binding that may be rebound
- `val field: T` declares a field that cannot be assigned after initialization
- `var field: T` declares a field that may be assigned through member syntax, subject to its access rules
- assigning to a `val` local or `val` field is rejected
- field writeability is not Rust borrowing and does not imply exclusive access
- host-backed fields follow the same source-level rule when exposed as Kagari fields, plus host policy checks

### Types

Type applications resolve their base name using the same bindings as named type
annotations in the Type space. A generic parameter, explicit Type declaration, or
Type import shadows an
unqualified standard type constructor (`Map`, `Set`, `Option`, or `Result`). An
ambiguous or unresolved explicit binding does not fall back to a standard type.
Explicit empty argument lists are invalid and are preserved during recovery;
`T<>` is never interpreted as `T`. Failed applications retain any known base and
argument declarations for tools, without making the application executable.
Navigation within an unknown argument does not select the enclosing base type.

A local binding annotation supplies type arguments to a Struct initializer with
the same declaration identity, including parameters absent from its fields.
For example, `val marker: Marker<bool> = Marker { value: 42 };` fixes `T = bool`
for `struct Marker<T> { val value: i32 }`. Known field types propagate this context
to nested Struct initializers. Field types and generic bounds are still checked;
an unrelated annotated type cannot supply constructor arguments. Function return
annotations also supply context to tail expressions and explicit return operands.
Context propagates through blocks, if/match branches, Tuple members and Array
elements. Enum constructors also consume matching nominal context, including
unit variants without parentheses. Known payload types propagate context
to nested constructors; arity, payload types and generic bounds remain checked.
Concrete parameter types of resolved local and imported functions supply argument
context, including through source facades. Extra arguments are still checked.
Trait methods use the same argument-context rules after substituting the receiver
for `Self`. A function body collects structural type constraints from expected results,
arguments and later local uses. Deferred obligations are revisited until those
constraints stabilize; later arguments can supply context to earlier constructors
and closures. A shape-unique declared implementation constrains both its receiver
and trait arguments; its instantiated bounds propagate constraints to dependent
implementations. An expected concrete generic return type can constrain a callback
result. Calls to a closed Native function use its declared types as context;
inference does not specialize the provider. Applicability and all bounds remain
checked after inference; ambiguous candidates cannot supply guessed types.
This does not change source-order, exactly-once runtime evaluation. Caller-owned generic binders are valid context,
including after trait `Self` substitution; unresolved callee binders are not.
Binder ownership, rather than parameter spelling, controls this distinction.
Uninferred binders leave unknown positions in an argument's context without
removing its independently known members. For example, a parameter
`(Token<i32>, T)` supplies `Token<i32>` to the first member of
`(Token::Empty, true)` while inferring `T` from the second member. Unknown
positions must be resolved before a generic call or constructor is accepted;
merely carrying an unknown position through a container does not infer it.
For tooling, failed inference preserves known members and nominal identities;
only unresolved positions become error types after the diagnostic. Such results
remain unavailable to code generation.

Local annotations may contain `_`, including nested forms such as `List<_>`
and `fn(_) -> _`. Each hole is a distinct body-local variable and must resolve
before code generation. Declaration signatures, fields and associated type
definitions remain explicit and do not accept inference holes.

Calls accept positional type arguments after `::`, for example
`identity::<i32>(42)`, `Ok::<i32, String>(42)` and
`values.iter().collect::<Vec<i32>>()`. A method lists its own type parameters;
parameters fixed by its receiver are not repeated. All parameters must be listed
when the list is present; `_` requests inference for an individual position.
Explicit arguments are constraints, not conversions: incompatible arguments or
expected results are rejected. Empty lists, wrong arity, unknown types and type
arguments on nongeneric callables are errors. Associated type equality bindings
are accepted inside a type argument, but not as named call arguments.

Expected result types also constrain intermediate iterator values and callback
results through declared trait implementations. For example,
`val values: Result<Vec<i32>, String> = [Ok(42)].iter().collect();`
determines the error type of `Ok`. An unambiguous implementation can supply
structural equalities; multiple candidates remain deferred until more information
is available. Associated projections are normalized through their selected
implementation or declared bounds, never assumed to be injective.
An explicit callback annotation is checked under the enclosing declaration's
assumptions, including [dependent bounds](traits.md#ordinary-associated-types).
When a pending receiver prevents method selection, unresolved numeric
inputs to that receiver can take their ordinary defaults first. The body
then uses the available signature before defaulting unrelated literals.
For example, a subscript may still receive its required `u64` type from
the collection returned by the pending method.
Constructor field and payload checks use the same finalized recovery types as
result queries; unresolved positions do not hide conflicts in known siblings.
Member lookup likewise uses a known nominal declaration even if some of its type
arguments are erroneous: absent fields still diagnose, and existing fields retain
their declaration identities and substituted types. Only a wholly unknown or
error receiver suppresses dependent missing-member diagnostics.
Similarly, a partially erroneous Tuple remains a known noninteger index and
produces an invalid-index diagnostic in addition to its member error. An index
whose entire type is unknown or erroneous suppresses that dependent diagnostic.
Comparison and logical expressions retain their bool result type for tooling even
when operands contain errors. Known operand conflicts and equality-capability
failures remain diagnostic; unknown positions alone do not create duplicate
operator errors. Recovery types do not authorize code generation.
Binary expressions check the left operand first and pass its type as RHS context
for arithmetic and comparisons. Logical operators provide bool context instead.
This allows `Token<i32>::Empty == Token::Empty` and contextual generic calls;
explicit RHS type arguments remain authoritative and are checked for conflicts.
Runtime evaluation remains left-to-right and short-circuit behavior is unchanged.
When enclosing context is absent, earlier Array element types supply context to
later elements. An if branch that can complete normally supplies context to its
else branch; prior reachable, normally completing match arms supply context to
later reachable arms. Returning branches do not determine the result type, and
explicit conflicting types still diagnose. This propagation is forward only.
Array element-type merging includes only sequentially reachable, normally
completing elements. If an element always returns, it and the following elements
do not contribute to the array's element join. Following expressions still receive
independent semantic diagnostics even though they will not execute.
An if/while condition must produce bool on paths that complete normally. A
condition that always returns produces no condition value and does not receive
a bool mismatch diagnostic, but its internal expressions remain checked.
If such a condition belongs to an if expression, neither branch contributes a
result type or supplies context to the other branch. Branches still receive
independent semantic diagnostics. Cancellation during condition checking remains
distinct from a condition that cannot complete normally.
The operand of `return` is compared with the function return type only on paths
where that operand completes normally. A nested return has already exited the
function and does not produce an additional outer return value. Its own return
type is still checked; a bare `return` continues to require a Unit return type.
Assignment RHS expressions receive the checked target type as context, including
local, field and index targets. This does not change target writeability checks.
An initializer or assignment RHS is compared against its destination type only
when it can complete normally. A terminating RHS supplies no value for an
ordinary or compound assignment, so no assignment operation type check or final
write occurs. Inner expression diagnostics and invalid-target diagnostics remain;
annotated local types remain available to semantic queries.
Empty Array literals and the resolved standard Map/Set constructors consume the
same expected-type context in every expression position. Constructor arity and
container kind must still match; context does not coerce incompatible elements.
Local container annotations enforce the same `Eq + Hash` requirements as function
signatures, including nested containers and forwarded generic constraints.
Struct fields and enum payloads participate in the same body constraints: an earlier
member can supply context to a later nested constructor. A member whose type is
already known does not wait for unrelated generic parameters to be inferred.
This also applies within composite members: a field or enum payload declared
`(Token<i32>, T)` preserves the first tuple element's context while inferring
`T` from the second element.

```ebnf
type            ::= path generic_args?
                  | "!"
                  | array_type
                  | tuple_type
                  | function_type
                  | parenthesized_type
                  | qualified_type ;

function_type   ::= "fn" "(" type_list? ")" return_type? ;

array_type      ::= "[" type "]" ;

tuple_type      ::= "(" ")"
                  | "(" type "," (type ("," type)* (",")?)? ")" ;

parenthesized_type ::= "(" type ")" ;

generic_args    ::= "<" generic_arg ("," generic_arg)* (",")? ">" ;
generic_arg     ::= type | associated_type_binding ;
associated_type_binding ::= IDENT "=" type ;
qualified_type  ::= "<" type "as" trait_ref ">" "::" IDENT generic_args? ;

where_clause    ::= "where" where_predicate ("," where_predicate)* (",")? ;

where_predicate ::= type ":" type_bound_list ;

trait_ref       ::= path trait_arguments? ;
trait_arguments ::= generic_args | callable_arguments ;
callable_arguments ::= "(" type_list? ")" ("->" type)? ;

path            ::= (path_segment | "Self") ("::" path_segment)* ;

path_segment    ::= IDENT | "self" | "super" | "crate" ;
```

Kagari does not include Rust reference type syntax such as `&T`, and it does not include caller-slot alias parameters.

Trait names may be used directly as interface types.
Kagari does not expose Rust-style `dyn` trait-object, boxed trait-object, or borrow-dependent trait-object syntax.

The empty tuple type `()` is Kagari's unit type and the default result type
for functions without a declared result. The empty tuple expression `()`
produces the unit value, as does a normally completing block without a tail.
`(T)` groups a type and `(T,)` is a one-element tuple type. Likewise, `(x)`
groups an expression and `(x,)` constructs a one-element tuple.

Ordinary associated types use `type Item;` in traits and `type Item = T;`
in trait implementations. Trait arguments can bind outputs (`Reader<Item = i32>`),
and types can project them (`Self::Item`, `R::Item`, `<R as Reader>::Item`).
In [`<Identity as Family>::Item<i32>`](../../examples/syntax/generic-associated-types.kgr),
`<i32>` applies to the associated type `Item`, not to the trait `Family`.
A trailing header `where` precedes the opening brace of a struct, enum or trait;
for a trait it follows any supertraits. The subject is the whole written type:
`where Box<T>: Marker` requires `Box<T>`, not `T`, to implement `Marker`.
Conditions independent of generic
parameters and `Self` are [checked at declaration](traits.md#generic-bounds).
See [traits.md](traits.md#ordinary-associated-types) for the authoritative rules;
[the EBNF](../kagari.ebnf) defines their complete grammar.

### Impl Blocks and Methods

```ebnf
impl_block      ::= inherent_impl
                  | trait_impl ;

inherent_impl   ::= "impl" generic_param_clause? type where_clause? "{" impl_item* "}" ;

trait_impl      ::= "impl" generic_param_clause? trait_ref "for" type where_clause? "{" trait_impl_item* "}" ;
trait_impl_item ::= attribute* (method_decl | associated_type_def | associated_const_def) ;
associated_type_def ::= "type" IDENT generic_param_clause? "=" type where_clause? ";" ;
associated_const_def ::= "const" IDENT ":" type "=" expr ";" ;

impl_item       ::= attribute* method_decl
                  | attribute* visibility? associated_const_def ;

method_decl     ::= visibility? ("native" method_sig ";" | method_sig block) ;

method_param_list
                ::= receiver_param ("," param_list)? (",")?
                  | param_list ;

receiver_param  ::= "self"
```

Notes:

- an inherent `impl` can define a scalar constant, e.g. `pub const MAX: i32 = 42;`;
  both type and initializer are required. See [Associated Constants](traits.md#associated-constants).
- method receivers do not introduce Rust-style borrowing or caller-slot aliasing
- method receivers use the ordinary parameter value model

### Blocks and Statements

Callable bodies and their nested blocks may declare named `fn` and `async fn`
functions. A local declaration requires a body and no trailing semicolon. Its
parameter types and omitted-result-as-unit rule match ordinary functions.

```kagari
fn outer(base: i32) -> i32 {
    val result = add(base, 1);
    fn add(value: i32, delta: i32) -> i32 { value + delta }
    result
}
```

Here `add` is visible before its declaration: the call passes `base` explicitly.
Calling `outer(41)` returns `42`. Reading `base` directly inside `add` is an error.

- A local function name is visible throughout its declaring block and descendants,
  including before its declaration. Self recursion and mutual recursion are allowed.
  Duplicate function names in one block are errors; an inner block may shadow an
  outer name. A `val`/`var` binding shadows a same-block function after its own
  initializer, regardless of the function declaration's textual position.
- Local functions cannot capture enclosing parameters, locals, pattern bindings or
  method `self`. An inaccessible enclosing value blocks same-named module fallback.
  Pass outer data as arguments; use a closure when capture is required. Closures
  inside a local function may capture that function's values, but cannot bypass its
  barrier to enclosing values. Module declarations/imports and visible named local
  functions remain accessible.
- Each local function owns its generic parameters and bounds. Outer function,
  trait and impl parameters and contextual `Self` are unavailable. A local may
  declare a new parameter with the same spelling. Callers may pass their own types
  to that independent declaration.
- Local functions follow the [named function value rules](#functions).
  Leaving the block does not invalidate a saved callable.
- A declaration executes no initialization or body code. Its body is checked even
  when unused or unreachable. Return, propagation, loop control and await stay
  inside their own callable boundaries. Recursion retains execution storage limits and
  cooperative cancellation; async functions retain ordinary future semantics.
- Local declarations remain private to their block: module paths, imports and
  exports cannot name them. Visibility modifiers and declarations in constant
  initializers are rejected. Applicable metadata/tool attributes and lexical lint
  policy are supported; unsupported reflection, registration and role attributes
  remain errors. Unlike a local `fn`, a `struct` cannot be declared inside a
  function body or nested block; declare it at module scope instead. Other local
  types, traits, impls and imports are also unsupported.

For example, a returned local value requires no captured environment:

```kagari
fn make_increment() -> fn(i32) -> i32 {
    fn increment(value: i32) -> i32 { value + 1 }
    increment
}
```

Retained callable values pin their defining code generation across reload, like
existing closures. New values use the new implementation.

```ebnf
block           ::= "{" stmt* expr? "}" ;

stmt            ::= attribute* function_decl
                  | "static" ("val" | "var") IDENT type_annotation "=" expr ";"
                  | binding_stmt
                  | assign_stmt
                  | expr_stmt ;

binding_stmt    ::= binding_kind range_pattern type_annotation? init_expr? ";" ;

binding_kind    ::= "val"
                  | "var" ;

type_annotation ::= ":" type ;

init_expr       ::= "=" expr ("else" block)? ;

assign_stmt     ::= place_expr assign_op expr ";" ;

assign_op       ::= "="
                  | "+="
                  | "-="
                  | "*="
                  | "/="
                  | "%="
                  | "&="
                  | "|="
                  | "^="
                  | "<<="
                  | ">>=" ;

expr_stmt       ::= expr ";"
                  | block | if_expr | match_expr | loop_expr | while_expr | for_expr ;

if_expr         ::= "if" condition block ("else" (if_expr | block))? ;

while_expr      ::= "while" condition block ;

for_expr        ::= "for" pattern "in" expr block ;

return_expr     ::= "return" expr? ;

break_expr      ::= "break" expr? ;

continue_expr   ::= "continue" ;

condition       ::= binding_condition
                  | expr ;

binding_condition
                ::= "val" pattern "=" expr ;
```

A final expression without `;` is the block result. An expression statement
discards its result. Before another statement or tail, the semicolon is optional
when the full expression is a block, `if`, `match`, `loop`, `while` or `for`.
At statement start a bare expression of one of these forms ends before a
following `(`, regardless of whitespace. In `if done { return true; } (a & b) != 0`
the comparison is the tail. Parenthesize the callee to call a block result
here, as in `(if ok { f } else { g })(x)`. In an initializer or another operand
the ordinary postfix grammar still applies. Extending an expression with a
field, operator or other suffix removes the semicolon exemption.
A binding or assignment still requires its own semicolon. Assignment is a
statement, not an expression. Both shift assignments require adjacent
operator characters. See [value semantics](value-semantics.md#evaluation-and-assignment) for target
evaluation, the compound read and the final write.

`return` exits the current callable. `break` and `continue` target the innermost
enclosing loop body in that callable. All three have type `!` and can appear
directly in a match arm. The optional operand of `return` or `break` is a full
expression evaluated once before the transfer. An exit during that evaluation
supersedes the transfer. The enclosing arm or statement owns the separator.

```text
fn choose(n: i32) -> i32 {
    match n {
        0 => return 10,
        _ => (),
    }
    loop { break n + 1 }
}
```

Each reachable `break value` contributes to the type of its `loop`, even
when the loop result is discarded. A bare `break` contributes `()`. Without
a reachable exit the loop has type `!`. A `while` or `for` produces `()` on
normal completion and allows only bare `break`. A diverging condition or
iterable prevents entry into the body and produces no result.

Binding and iteration rules apply throughout the block.

- `val x = ...` declares a local binding that cannot be rebound.
- `var x = ...` declares a local binding that may be rebound.
- function parameters are local bindings and cannot be rebound.
- `const` declares a compile-time immutable value.
- writability of fields is controlled by `val`/`var`, types and visibility;
  direct Host fields additionally require a writable handle and installed setter.
  Compound assignment to a Host field is rejected. See
  [Host field and method access](host-interop.md#kagari-side-semantics).
- `for` syntax is Rust-like and requires the source to satisfy
  [the `Iterable` protocol](builtins.md#iteration-protocols). An `Iterator` bound
  alone is not enough. Core supplies `Iterable` for arrays and bounded
  fixed-width integer ranges. When a unique implementation determines
  `Iterable::Item`, uses of the loop binding can constrain that type before
  numeric defaulting. For example, `for i in 1..=64 { a[i] += 1; }` with
  `a: [i32]` infers `u64` for both endpoints and `i`. Without a constraint
  these integers default to `i32`. An explicit `i32` endpoint fixes `i` to
  `i32` and the array access then requires an explicit conversion.

Ordinary declarations use one pattern, including simple names, `_`, tuples and
owned structs. An initializer is required; its optional omission in the recoverable
grammar does not permit delayed initialization. For example:

```text
val Point { x: coordinate, .. } = make_point();
var (left, right): (i32, i32) = make_pair();
```

The annotation describes the whole initializer and supplies its inference/coercion
context. Leaf types come from checked projections, without per-leaf conversions.
The initializer resolves in the previous lexical scope and executes exactly once;
all new leaves become visible together after declaration completion. Thus RHS `x`
in `val (x, y) = (x + 1, 3);` denotes the previous binding. As in `match`,
`for` and binding conditions, each bare name (including a shorthand leaf)
selects a visible Value constructor before introducing a local. A selected
variant or unit struct never binds, even on a payload or type mismatch.
Neither a Type-only alias nor a constant is such a constructor. Ordinary
locals may shadow other locals. This selection does not depend on `else`,
capitalization, mutability or the initializer type.
`_` creates no local. The outer `val`/`var` controls every real leaf; rebinding an
extracted leaf does not write back to the source object. Object leaves retain shared
identity, and captured `var` leaves use shared cells.

Without `else`, the pattern must be conservatively irrefutable: literals, ranges
and explicit variant patterns are rejected, even for single-variant enums.
With `else`, a refutable pattern is allowed. For example,
`var Some(n) = next() else { return; };` calls `next()` once. On success the
statement introduces mutable `n` and skips the block. On failure the block runs
in the pre-declaration scope: an outer `n` remains visible, but the pattern's `n`
is not. The block must not complete normally on any path (`return`, a valid
`break` or `continue`, or another diverging expression); the final `;` is required.
Neither form accepts a bare top-level alternative or a match guard. Grouped and
nested alternatives must bind the same names with the same types.
Decomposition supports owned tuples, structs and enum payloads, not Host objects or
interface values. This restriction does not exclude otherwise valid
simple name/wildcard bindings of those values. Required extraction follows pattern
source order; `_`, rest and nested subpatterns needing neither a binding nor a
runtime decision cause no projection. Static field-access checks still apply.
Initializer effects, traps, cancellation and temporary/capture-cell cleanup retain
the ordinary execution contract. See the runnable
[binding example](../../examples/syntax/binding-patterns.kgr).

The structural model follows Rust 1.90's
[let statements](https://doc.rust-lang.org/1.90.0/reference/statements.html#let-statements),
[patterns](https://doc.rust-lang.org/1.90.0/reference/patterns.html) and
[binding scopes](https://doc.rust-lang.org/1.90.0/reference/names/scopes.html#pattern-binding-scopes).
Kagari deliberately differs in declaration-wide writeability, bare-name shadowing,
conservative irrefutability and shared-GC value semantics; Rust moves, borrowing and
per-leaf `mut` are not adopted.

Function return checking distinguishes normal completion from explicit `return`.
The tail expression (or Unit when absent) must match the declared result only when
control can reach the end. Each explicit return operand is checked independently.
When a call argument or aggregate member returns from the enclosing function,
later arguments/members and the enclosing call/construction are not executed.
If the callee expression itself exits, explicit arguments are likewise skipped.
HIR records this termination explicitly rather than inventing a callable target;
argument source still receives independent diagnostics, and a normally produced
non-callable value remains invalid.
Those unreachable generic calls do not create concrete instances.
For script functions, a terminating argument supplies neither a parameter value
nor a generic inference constraint. Such calls do not require missing generic
arguments to be inferred, but arity checks and independent argument diagnostics
still apply. An argument with a normally completing path must match the parameter
type on that path.
Script function, trait method and standard-library parameter type comparisons
share this completion rule. This includes concrete standard parameters such as
the bool condition and String message of debug assertions; arity remains checked
even when argument evaluation will exit the enclosing function.
An explicit type argument still has to satisfy its declared bounds. A
fallback to `!` caused solely by a terminating operand supplies no such
type argument.
Math min/max/clamp and abs constrain only operands that can produce values;
debug assert_eq likewise compares only produced operand types. Other operands
still receive their own constraint diagnostics. A call terminated while evaluating
its operands requires no concrete result layout, since no result is produced.
Enum payload arguments use the same parameter comparison rule. A constructor
terminated by a payload does not require otherwise missing generic arguments or
a concrete enum layout. Explicit type arguments, payload arity and independently
invalid normally completing payload values remain checked.
Struct field initializers follow the same value-production rule: terminating
fields supply no generic inference constraint or assigned value. A construction
that exits during field evaluation requires no missing generic arguments or
result layout. Missing, duplicate and unknown fields, and independently invalid
normally completing field values, still receive diagnostics.
Unary negation and logical not constrain their operands only on normally
completing paths. Inner errors remain visible. Negation with no produced operand
has no inferred numeric result. IR registers expression result layouts through a
single normal-completion boundary, including nested tuples and arrays.
Binary operands likewise contribute type constraints only when they produce a
value. Known invalid counterpart types remain errors even when the operation
cannot execute. A terminating left operand does not supply RHS inference context.
Logical operators retain bool results on short-circuit paths; ordinary arithmetic
with an absent operand has no inferred numeric result.
The same termination rule applies to operators and runtime helper arguments.
A short-circuit operator can still complete along the path that skips its right
operand. A return during a while condition or assignment RHS exits the function
before the loop branch or assignment commit.
If evaluation of an assignment target's receiver or index returns, no target
location is produced. Remaining indexes, the RHS and the final write are skipped
for both ordinary and compound assignment.
A position in an Array or standard List requires `u64` on normally completing
paths. Tuple selectors and user-defined `Index<Key>` keep their own rules.
When index evaluation always exits, an Array retains its known element type;
a Tuple has no selected member type. Invalid receiver kinds and Tuple binding
writeability remain checked. Rust [indexed reflection](reflection.md#access-control)
is a separate operation, not a Script assignment form.
A field read whose receiver cannot complete has no produced receiver or member
value. It does not resolve a field target or result layout. Missing member names
and receiver expression errors still diagnose; normally completing receivers
retain the usual member existence and type checks.
Index reads likewise require a normally produced receiver before applying
receiver/index compatibility rules. An index expression still receives its
independent semantic diagnostics when the receiver always exits, but it does
not execute and the read has no inferred element value.
A match scrutinee that cannot complete normally supplies no value to compare
against patterns, and no arm contributes to the match result type. Arm source
still receives independent diagnostics. When the scrutinee has a completing
path, pattern compatibility and arm result joins remain checked.
Match arms are considered in source order. A wildcard or binding pattern matches
every remaining value. Without a guard, or with a guard that cannot complete
normally, it excludes subsequent arms from result types, completion paths and
concrete generic instantiation. A normally completing guard may return false and
continue to the next arm; a refutable pattern may fail without running its guard.
If a guard cannot complete, its arm value contributes no result type or completion
path. All arm source still receives independent name and expression diagnostics.
Branches that return or otherwise cannot complete do not contribute a value type
to an if/match join. Unreachable source still receives semantic diagnostics.
An unconditional loop completes only through a reachable break in that loop;
breaks in nested loops do not exit it. While-loop completion conservatively
includes the zero-iteration path, without constant-condition evaluation.

### Never type

The type `!` has no values. It is permitted in every type position, including
function results, parameters, generic arguments and associated types. It differs
from `()`, which has one value and indicates normal completion without a payload.
A user function declared `-> !` must have no normal
return or fallthrough path. Calls use their checked result contracts, including
generic substitution and callable/trait dispatch, to determine normal completion.

An expression that cannot complete normally has type `!`. This includes blocks
that return/break/continue, unconditional loops without a reachable break, and
expressions whose required operands cannot complete. Short-circuit operands keep
their conditional evaluation. A divergent expression can be used at any expected
expression type, without producing or converting a runtime value. Divergent arms
do not constrain the result of a branch join. An inferred closure with neither a
normal body result nor an explicit returning value has result `!`.
An otherwise unconstrained inference variable supplied only by divergence falls
back to `!` after ordinary constraints and numeric defaults. This fallback cannot
override a type learned from another argument or an expected callable result.

This expression coercion does not recurse into type arguments: `Vec<!>` and
`Vec<i32>` remain distinct, as do `fn() -> !` and `fn() -> i32`. A closure
literal can still receive its result type from its expected callable signature.
`Result<T, !>` can contain `Ok(T)` but cannot contain an `Err` value. Empty matches
can eliminate a value of an uninhabited type. User-defined zero-variant enums
remain distinct types. No arbitrary trait obligations
are waived because a value or expression is uninhabited. For an input of
`!`, alternatives of one pattern must agree on structural context regardless
of order. A wildcard supplies no constraint; `(_ | A | B)` cannot reconcile
distinct unit struct owners `A` and `B`. This does not reorder matching.

Loops and recursive calls returning Never retain cooperative cancellation,
execution storage limits, roots and cleanup. It does not change trap
categories or roll back side effects completed before a trap.

### Expressions

```ebnf
expr            ::= range_expr ;

range_expr      ::= logic_or_expr? ".." logic_or_expr?
                  | logic_or_expr? "..=" logic_or_expr
                  | logic_or_expr ;

logic_or_expr   ::= logic_and_expr ("||" logic_and_expr)* ;

logic_and_expr  ::= equality_expr ("&&" equality_expr)* ;

equality_expr   ::= compare_expr (("==" | "!=" | "===" | "!==") compare_expr)* ;

compare_expr    ::= bit_or_expr (("<" | "<=" | ">" | ">=") bit_or_expr)* ;

bit_or_expr     ::= bit_xor_expr ("|" bit_xor_expr)* ;
bit_xor_expr    ::= bit_and_expr ("^" bit_and_expr)* ;
bit_and_expr    ::= shift_expr ("&" shift_expr)* ;
shift_expr      ::= additive_expr (("<<" | ">>") additive_expr)* ;

additive_expr   ::= multiplicative_expr (("+" | "-") multiplicative_expr)* ;

multiplicative_expr ::= cast_expr (("*" | "/" | "%") cast_expr)* ;

cast_expr       ::= unary_expr ("as" type)* ;

unary_expr      ::= ("!" | "-") unary_expr
                  | postfix_expr ;

postfix_expr    ::= primary_expr postfix_op* ;

postfix_op      ::= call_suffix
                  | field_suffix
                  | index_suffix
                  | propagation_suffix
                  | await_suffix ;

call_suffix     ::= ("::" generic_args)? "(" arg_list? ")" ;

arg_list        ::= arg ("," arg)* (",")? ;

arg             ::= expr ;

field_suffix    ::= "." IDENT ;

index_suffix    ::= "[" expr "]" ;

propagation_suffix ::= "?" ;

await_suffix    ::= "." "await" ;

primary_expr    ::= literal
                  | interpolated_string
                  | path
                  | explicit_enum_path
                  | explicit_callable_path
                  | if_expr
                  | parenthesized_expr
                  | tuple_expr
                  | array_expr
                  | collection_expr
                  | struct_expr
                  | closure_expr
                  | async_block_expr
                  | return_expr
                  | break_expr
                  | continue_expr
                  | while_expr
                  | for_expr
                  | loop_expr
                  | match_expr
                  | block ;

loop_expr       ::= "loop" block ;

parenthesized_expr
                ::= "(" expr ")" ;

tuple_expr      ::= "(" ")"
                  | "(" expr "," expr_list? ")" ;

expr_list       ::= expr ("," expr)* (",")? ;

array_expr      ::= "[" (expr_list | expr ";" expr)? "]" ;

collection_expr ::= path generic_args? "::" "["
                    (expr_list | entry_list | expr ";" expr)? "]" ;
entry_list      ::= entry ("," entry)* (",")? ;
entry           ::= expr ":" expr ;

struct_expr     ::= path generic_args? "{" struct_init? "}"
                  | explicit_enum_path "{" field_init_list? "}" ;

struct_init     ::= field_init_list
                  | struct_update_base
                  | field_init ("," field_init)* "," struct_update_base ;

struct_update_base ::= ".." expr ;

explicit_enum_path ::= path generic_args "::" IDENT ;

explicit_callable_path ::= path "::" generic_args ;

field_init_list ::= field_init ("," field_init)* (",")? ;

field_init      ::= IDENT
                  | IDENT ":" expr ;

async_block_expr ::= "async" block ;

closure_expr    ::= ("async")? "|" closure_param_list? "|" closure_body ;

closure_param_list
                ::= closure_param ("," closure_param)* (",")? ;

closure_param   ::= IDENT (":" type)? ;

closure_body    ::= expr
                  | block ;

match_expr      ::= "match" expr "{" match_arm_list? "}" ;

match_arm_list  ::= match_arm ("," match_arm)* (",")? ;

match_arm       ::= pattern match_guard? "=>" match_body ;

match_guard     ::= "if" expr ;

match_body      ::= expr
                  | block ;

literal         ::= scalar_literal | BYTE_STRING ;

scalar_literal  ::= INTEGER
                  | FLOAT
                  | CHAR
                  | BYTE_CHAR
                  | STRING
                  | "true"
                  | "false" ;

interpolated_string ::= '"' STRING_TEXT? interpolation_hole
                        (STRING_TEXT | interpolation_hole)* '"' ;

interpolation_hole ::= "{" IDENT (":" ("?" | format_spec))? "}" ;
format_spec ::= (FILL? ("<" | "^" | ">"))? "+"? "#"? "0"? DECIMAL?
                ("." DECIMAL)? ("b" | "o" | "x" | "X" | "e" | "E")? ;
```

`STRING_TEXT` contains cooked text/escapes and doubled literal braces; physical
newlines are permitted. Hole delimiters are recognized before decoding escapes.
A format specifier must be nonempty. A space may be a fill character.
No trivia or comments are permitted between parts. Raw text and cooked strings without holes use `STRING`.
See [String literals](#string-literals) for decoding and delimiter rules.

### Expression Notes

- `C::[x, y]`, `M::[k: v]`, `C::[]` and `C::[value; count]` use
  [collection construction](collection-access.md#construction). The target
  must be a type path, including an in-scope `Self` or type parameter.
  Ordinary postfix operations follow the closing bracket, as in
  `Vec::[1, 2][0]`. A trailing comma is allowed on nonempty element and
  entry lists. Each entry requires its own key and value. A repeat has
  exactly two operands. This suffix is confined to expressions.
- `[e1, e2]` and `[value; count]` construct builtin `[T]` arrays, independently
  of installed library declarations. `[T]` context supplies the invariant element
  type, including empty arrays. An empty array needs an element type from context
  or later constraints.
  Array elements are writable; length cannot change. `var` permits rebinding to a
  different array without redirecting aliases of the old object. Array syntax
  does not construct growable library storage.

- A `match` guard is evaluated after its pattern binds names. It must be `bool`;
  a false guard continues to the next arm, even for an otherwise irrefutable
  pattern. Guards are evaluated only for matching patterns.
- For an enum scrutinee the arms must cover every possible variant **and payload**.
  For example, `Event::Hit { ready: true, .. }` does not cover `Hit` with `ready`
  false. Alternatives combine, but combinations of fields must be covered together.
  A wildcard or binding can cover the remainder. A guard that can complete normally
  adds no coverage, even `if true`; a guard that cannot complete covers its matched
  cases because control cannot reach the next arm. A guard can mutate shared fields through
  aliases before returning false. Coverage cannot combine mutually exclusive readings of a
  writable field across such a guard as though the field had stayed unchanged. Provably uninhabited payloads
  (such as `!`) need no arm. The diagnostic names missing or partially covered
  variants in declaration order. This check is specific to enum scrutinees;
  it does not diagnose redundant arms or prove arbitrary guard conditions.
- `if val pattern = expr` and `while val pattern = expr` evaluate `expr` once
  per condition check. On a match, names are visible only in the then branch or
  loop body. A failed match selects `else` or exits the loop.
- `|` pattern alternatives share one binding scope. Each alternative must bind
  the same names with the same types. Range patterns accept `i32` or `char`
  literal or local scalar `const` bounds that exactly match the scrutinee's domain.
  Byte characters keep their fixed `u8` type and support literal/alternative
  patterns, not range patterns. `..` excludes the upper bound and `..=` includes it.
- [Range expressions](#range-expressions) construct bounds, not arrays.
  Only bounded fixed-width integer ranges have Core `Iterable` implementations.
- Array length is fixed at construction; there are no type-level lengths or
  borrowed slice views. Array positions take a single `u64`, not a range.
- closure syntax is included at the surface level; capture behavior is specified in the non-grammatical constraints section.
- struct literals permit field shorthand such as `Point { x, y }`.
- Enum constructors accept `Token<i32>::Empty` and
  `Token<i32>::Data(7)`. The explicit arguments belong to the enum declaration,
  use normal annotation resolution and bound checks, and supply payload context.
  Qualified and imported enum paths use the same declaration identity. Explicit
  arguments override contextual inference; incompatible enclosing types reject.
- A named variant declares labels, not `val`/`var` fields: `Hit { amount: T, ready: bool }`.
  Construct it with braces, e.g. `Event<i32>::Hit { ready, amount: read() }`.
  Shorthand uses the same-named value. Supply each declared label exactly once;
  unknown or repeated labels, positional calls and `..base` updates are errors.
  Values evaluate once in written order and occupy the slots of their declared
  labels, regardless of initializer order.
- Struct literals accept explicit type arguments, such as `Marker<i32> { value: 7 }`.
  These arguments use annotation name resolution, arity and bound checks, and
  supply the field context even when an enclosing expression expects another type;
  incompatible enclosing types are diagnosed. The parser recognizes constructor
  arguments only when the closing `>` is followed by `{`, preserving comparisons.

Unknown annotation members retain error types without suppressing independent
constraints on known members. For example, `HashMap<f32, Missing>` reports the invalid
Eq + Hash as well as the unknown type. An unknown key by itself does not establish
an Eq + Hash violation; nested known key and element applications are still checked.
Recovery holes do not disprove a structural protocol; known siblings
still enforce their requirements. General trait implementation lookup waits for
the member types it needs to resolve.
Standard bounds use the same rules in function calls and user-type applications.
For example, a caller's `T: PartialEq` also satisfies PartialEq for `(T, i32)`;
an unconstrained `T` does not establish that recursive requirement.

### Range expressions

The operator and the presence of operands select exactly one of the
[six Core value structs](builtins.md#range-values-and-bounds). This is not
an overload or a constructor call. No import is required. A local `Range`
can change what a written type or literal names, never what `a..b` constructs.
An expected type cannot change the form: `val r: core::ops::Range<i32> = 1..=2;`
is invalid. `..` is `RangeFull`, with no inferred or implicit type argument.
Core deliberately declares `RangeFull` with braces. Explicitly importing it
therefore leaves a same-named function in Value scope unaffected. Write `..`
or `RangeFull {}`, not bare `RangeFull`.

Both `a..=` and `..=` are errors: `..=` always requires an end. Preserve the
operator, the missing position and any start for diagnostics and completion;
never treat either as an open or full range. Pattern bounds, pattern rest and
[struct update](#struct-update-expressions) use their own grammars.

When an endpoint is present, infer one `T` as for ordinary value fields.
The same types are legal in annotations, explicit literals and range syntax.
No integer, comparison or stepping constraint applies to construction. A
matching target, including a resolved alias, supplies `T` to each operand.
Without that context, unify completing operands symmetrically, normalizing
associated outputs and using ordinary nested constructor inference and literal
defaults. Do not promote numbers or use one operand as an implicit interface
conversion target. [Divergence](#never-type) supplies no endpoint value;
unreachable syntax is still checked. Inference order does not change
[evaluation order](value-semantics.md#ranges-and-interval-copying).

```text
use core::ops::{Range, RangeFull};

val words = "left".."right";           // Range<String>
val letters = 'a'..='z';               // RangeInclusive<char>, not iterable
val bytes: Range<u8> = 1..4;           // Both literals are u8.
val all = RangeFull {};                // Same value as ..
val bad = 1i32..2u32;                  // Error in either order.
val also_bad: RangeFull<i32> = ..;     // Error: no type parameter.
```

For `v: Read` and `b: B` implementing the object-safe `Read`, reject both
`v..b` and `b..v` without context. With `type Views = Range<Read>;`,
`val x: Views = b..v;` and `val y: Views = v..b;` apply the same
[checked conversions](traits.md#accepted-interface-conversion-context) as
`Range<Read> { start: b, end: v }` and its reversed literal. An unrelated
concrete type still fails the required implementation check.

### Struct update expressions

`Player { health: 200, ..base }` creates a new Player using explicit fields and
remaining fields from base. `Player { ..base }` is also supported. Exactly one
base expression may appear at the end, without a trailing comma. Unlike pattern
rest, update `..` requires an operand; `..=` is not an update marker.

For either struct form, the base must have the same nominal owned struct type and normalized type arguments.
No type-changing update, structural conversion, interface adaptation or host/view
projection is implied. Every field must be accessible, including omitted fields
and the all-overridden case. Duplicate/unknown fields remain errors. Without a
base, every field remains required. A normally produced base can constrain generic
arguments not supplied by explicit fields; target context flows into the base before
constructor inference is finalized. This includes ordinary contextual static calls:

```text
val next = Player { health: 200, ..Default::default() };
```

Default is an [ordinary core trait](builtins.md#default-construction), not a special
case in construction. A non-generic target or supplied generic context constrains
the call's Self; otherwise unresolved arguments remain diagnostics.
Explicit fields execute once in source order, then the complete base expression
executes once, even if all fields are overridden. Only omitted fields are read,
after base evaluation, and a fresh outer struct is constructed. Inner object fields
retain shared identity and the base remains usable. Earlier exits skip later effects
and final construction while preserving completed effects and ordinary root cleanup.
See [value semantics](value-semantics.md#struct-update-construction) and the runnable
[update example](../../examples/syntax/struct-update.kgr).
The reference is Rust 1.90's
[struct expressions](https://doc.rust-lang.org/1.90.0/reference/expressions/struct-expr.html#functional-update-syntax)
and [operand order](https://doc.rust-lang.org/1.90.0/reference/expressions.html#evaluation-order-of-operands).
Kagari retains its GC/shared-value model rather than Rust moves, partial invalidation,
Copy/Drop restrictions or borrow semantics.

### Patterns

Patterns use the same grouped, tuple, alternative and range punctuation as Rust,
within Kagari's supported pattern kinds.

```ebnf
pattern         ::= or_pattern ;

or_pattern      ::= range_pattern ("|" range_pattern)* ;

range_pattern   ::= primary_pattern range_pattern_tail? ;

range_pattern_tail ::= ".." range_bound
                     | "..=" range_bound ;

pattern_literal ::= scalar_literal | "-" INTEGER | "-" FLOAT ;
range_bound     ::= pattern_literal | path ;

primary_pattern ::= "_" | pattern_literal | path | tuple_struct_pattern
                  | struct_pattern | tuple_pattern | parenthesized_pattern ;

parenthesized_pattern ::= "(" pattern ")" ;

tuple_pattern   ::= "(" ")"
                  | "(" ".." ")"
                  | "(" positional_pattern "," pattern_list? ")" ;

positional_pattern ::= pattern | ".." ;
pattern_list    ::= positional_pattern ("," positional_pattern)* (",")? ;

tuple_struct_pattern
                ::= path "(" pattern_list? ")" ;

struct_pattern  ::= path "{" field_pattern_list? "}" ;

field_pattern_list
                ::= field_pattern ("," field_pattern)* ("," "..")? (",")?
                  | ".." (",")? ;

field_pattern   ::= IDENT
                  | IDENT ":" pattern ;
```

A constructor pattern uses a plain path. For example, match a value of type
`Option<i32>` with `Option::Some(item)`, not `Option::<i32>::Some(item)`.
Explicit type arguments in a pattern are rejected even when the parser can
retain them for recovery. A constructor expression can supply type arguments.

`(p)` groups a pattern; `(p,)` is a one-element tuple pattern. Tuples and positional
variants accept at most one `..` per list, including `(..)` and `Packet::Data(..)`.
In `(first, .., last)` the prefix counts from the start and the suffix from the
end. The omitted span can be empty, but the explicit children must all fit.
Rest does not bind or read the skipped slots.

Braced struct and named-variant patterns match by label, not written position.
`Event::Hit { amount: n, .. }` binds `n` from `amount`; `Event::Hit { amount, .. }`
is shorthand. Both forms require every label unless they end with one `..`.
For `Point { x, y }`, `Point { x, .. }` and `Point { .. }` explicitly omit fields;
`Point { x }` is incomplete. Rest may omit zero fields and permits a trailing comma.
Unknown/duplicate-field, nominal type, generic substitution and field-access checks
still apply. An inaccessible field can be omitted with rest, but cannot be listed
even as `_`. The same rule applies recursively in match, for, binding conditions
and ordinary declarations.
The marker is not a range and introduces neither bindings nor field reads.

Character literals are valid patterns for `char` scrutinees. Character range
patterns use scalar-value ordering: `'a'..'z'` excludes the upper bound and
`'a'..='z'` includes it. Both bounds must be checked `char` constants (literal
values or resolved constant paths); integer bounds do not coerce to `char`.
For example:

```text
const FIRST: char = 'a';
const LAST: char = 'z';
fn classify(value: char) -> i32 {
    match value { FIRST..=LAST => 1, '🙂' => 2, _ => 0 }
}
```

These are matching predicates. In expression position the same punctuation
constructs a [range value](#range-expressions); it does not make character
ranges iterable.

A minus may prefix an integer or float literal pattern, not an arbitrary expression.
The signed value is checked against the target type: `-128` fits `i8`, `-129` does
not, and even `-0` is invalid for an unsigned scrutinee. Negative `i32` bounds
are allowed in two-ended range patterns; float bounds are not.
Reference and slice patterns (including slice rest) are not supported.
Local declarations use these patterns under the irrefutability and scope
rules in [Blocks and Statements](#blocks-and-statements).

### Place Expressions

Some language rules need a narrower notion than general expressions.
For example, an assignment target must name a storage location rather than a temporary value.

```ebnf
place_expr      ::= path place_suffix*
                  | postfix_expr place_suffix+
                  | parenthesized_place_expr ;

parenthesized_place_expr
                ::= "(" place_expr ")" ;

place_suffix    ::= "." IDENT
                  | "[" expr "]" ;
```

This category is used by semantic rules, even where the grammar above still permits a broader `expr`.

## Test selection

Outer `#[test]` marks a module-level Script function for the test variant.
Outer `#[cfg(test)]` selects a module-level item, including an import or
an entire module, only in that variant. A function can carry both controls.
Each control can occur once. Reject arguments on the marker, other
predicates, additional arguments, malformed forms and unsupported targets.
These controls use the existing grammar. Inspect all syntax and control
forms in opened files, including excluded inline bodies. Only active items
participate in name collection, type checking, implementation selection
and executable lowering. See [package selection](packages.md#test-selection).

A test requires a synchronous Script body with no generic parameters,
no arguments and a checked unit result. The root entry `main` cannot
be a test. Visibility is unchanged. A re-export has no separate test
identity. An invalid test declaration reports E0064. Validate the
whole selected variant before filtering cases. The [CLI runner](toolchain-tools.md#script-testing)
and [SDK suites](embedding-api.md#script-test-suites) use this selection;
assertions themselves are available outside test builds.

## Non-Grammatical Constraints

The following rules are part of the language design, but cannot be fully expressed in EBNF alone:

### Closure Capture Semantics

- closures use lexical scope
- closures may implicitly capture outer local bindings
- a closure parameter may omit its type only when a contextual `fn(...) -> ...`
  type supplies that parameter type
- captured `var` bindings that may be assigned by the closure are represented through a shared environment slot
- captured bindings that are only read may be captured by value or by handle according to the runtime value model
- object-like values follow the ordinary value model when captured; if the value is a shared object handle, the closure and outer scope observe the same underlying object
- each `for` iteration introduces a fresh loop binding for capture purposes

Examples:

```kagari
val x = 1;
val read = || x;          // captures value 1

var n = 0;
val inc = || { n = n + 1; };
inc();
inc();                    // n is now 2
```

### Rebinding Rules

- assigning to a local variable requires that the local binding be declared with `var`
- assigning to a function parameter is rejected
- assigning to a `const` item is rejected
- assigning to a `val` field is rejected
- assigning to a `var` field is allowed, subject to type and host policy
- modifying the internal state of an object is distinct from rebinding the variable that refers to that object
- ordinary object mutation follows type, field, and host policy

### Ordinary Parameter Semantics

Function and closure parameters, block-local functions and local statics
introduce names, not patterns. They cannot hide a visible Value constructor
(unit struct or enum variant). Check before installing the name, including
functions visible throughout the block. This does not reserve field labels,
Type-only names or ordinary local names.

Ordinary parameters use the language's ordinary value model:

- primitive scalar values are copied
- object-like script values are passed as ordinary values according to the runtime object model
- parameters are not rebindable storage slots

The exact runtime meaning of object values is specified outside this syntax document.

Associated constant and type-family syntax and constraints are specified in
[traits.md](traits.md#generic-associated-types); the authoritative grammar is
[the EBNF](../kagari.ebnf).

## Future Language Extensions

The following areas are outside this syntax specification:

- package visibility and `pub(in path)`
- lifetime/const-parameterized associated types and associated type defaults
- extended pattern grammar
- higher-kinded parameters and advanced trait solving
- host-exposed type syntax

## Parser Guidance

This document is the language-facing syntax specification.
The parser implementation does not have to mirror these rules one-for-one.
The [syntax coverage audit](../syntax-coverage.md) records which EBNF forms
have parser witnesses, known implementation gaps, or no focused test yet.

When parser implementation begins:

- the parser grammar may be normalized for the chosen parsing strategy
- precedence handling may be encoded structurally rather than textually
- additional recovery-oriented productions may be introduced without changing the source-language syntax

## Parser diagnostic budget

Parsing accepts a per-file `ParseLimits::max_diagnostics` (default 256). This is
an ordinary-diagnostic budget: exactly that many diagnostics are allowed; the
next diagnostic produces one additional `E0503` error at
its source location and stops grammar recovery. Zero accepts valid source and
stops at the first error. The unparsed suffix is retained verbatim in a CST error
node, including trivia and line endings; later declarations have no semantic
facts. Previously parsed declarations remain available to tools. Cancellation
still returns cancellation rather than a successful partial parse.

`AnalysisDatabase::set_parse_limits` and `SourceSession::set_parse_limits` apply
this policy to subsequent queries and compilation, even when source revisions
are unchanged. Existing snapshots remain immutable. Any limit error prevents code
generation.
This diagnostic budget does not bound lexing, source size, syntax depth, or diagnostics
generated by name resolution and type checking; those require separate limits.

`ParseLimits::max_nesting` separately limits simultaneously active recursive
entries for expressions, prefix expressions, types, modules, import trees, blocks,
if expressions and match patterns (default 64). Fixed precedence helpers do not
consume additional entries; entries are released when they return, so sibling
expressions do not accumulate depth. Zero rejects any such entry. Exceeding the
budget reports `E0503` for `parser nesting` at the next token,
then preserves the unparsed suffix using the same stop mechanism. This resource
error is additional to the ordinary diagnostic budget. Hosts should choose
conservative limits for their thread stack size; raising this limit does not make
parsing stackless.

`ParseLimits::max_tree_depth` bounds completed CST node depth (default 128).
Tokens do not count; leaf nodes have depth one. The parser tracks subtree depths
as it builds nodes, including checkpoint wrappers used by iterative binary and
postfix parsing. The first completed node deeper than the budget reports
`E0503` for `syntax tree depth` and stops further grammar
work. Remaining tokens are retained verbatim. Already open ancestors still close,
so an error-bearing CST can exceed the budget by those enclosing nodes; it is
never accepted for code generation. Wide sibling lists do not accumulate depth.
This check complements the recursive-entry budget, which stops recursive descent
before nodes finish. Both are required; downstream traversals over externally
constructed HIR and generic expansion retain their own resource obligations.

Body type checking limits recursive expression inference to 32 active entries.
Exhaustion reports a structured compile-limit diagnostic. Constraint solving
retries after a binding or union resolves an inference variable. Allocating
a variable or shortening its lookup path cannot trigger another round.
Numeric defaults precede propagation defaults and divergence defaults.
A final diagnostic pass checks the result. Cancellation applies throughout.

## Propagation

`expr?` is a postfix operator, at the same parsing level as calls, member access
and indexing. It unwraps success or returns failure from the nearest function,
closure or async block. It checks the operand's installed Try protocol and the return type's
FromResidual bound. Option, Result, ControlFlow and eligible source/native custom
carriers use the same operator; see [propagation protocols](builtins.md#propagation-protocols)
for associated output/residual types and error conversion rules. There is no exception-handler syntax.

## Interpolated strings

Ordinary `"..."` strings interpolate names. A hole captures one name with
an optional static format suffix. `name` is an ordinary value identifier:
normal name resolution admits locals, parameters, constants, accessible statics
and imported aliases, not arbitrary expressions or qualified paths. `{name}`
uses the canonical standard Display protocol; `{name:?}` uses Debug. Missing
implementations or generic bounds are compile-time diagnostics at each occurrence.
Inherent methods named `display` or `debug` and local bindings named `std` or
`Display` do not redirect interpolation. Raw strings never interpolate; the old
`f"..."` prefix is not supported.

[RFC 2795: implicit identifiers](https://rust-lang.github.io/rfcs/2795-format-args-implicit-identifiers.html)
informs name capture through ordinary scope lookup. Kagari deliberately differs:
ordinary strings interpolate without a formatting macro, holes admit no arbitrary
expressions, and each occurrence reads and formats its name in order as specified
below. This is not eager capture of all arguments at string entry.

```kgr
val name = "Kagari";
val score = 40 + 2;
val message = "Hello {name}, score={score}";
val diagnostic = "name={name:?}";
val braces = "{{{name}}}";
```

Literal `{{` and `}}` produce single braces. Text uses the cooked escape and
multiline rules above. Delimiters are recognized in source, not decoded text:
`\u{7B}` produces a literal opening brace and cannot open a hole. Unmatched single
braces, empty holes, invalid escapes and unsupported format suffixes are
diagnostics. Bind fields, calls and other expressions outside the string.

| Suffix example | Input and result |
| --- | --- |
| `{name:-^8}` | Display, then center with `-`. For `abc` the result is `--abc---`. |
| `{id:#06X}` | Integer, uppercase hexadecimal. For 255 the result is `0x00FF`. |
| `{price:+.2}` | Float rounded to two fractional digits. For 3.125 the result is `+3.12`. |
| `{n:05}` | Signed padding after the sign. For −7 the result is `-0007`. |

Width is a minimum count of Unicode scalars. Padding uses spaces by
default. `<`, `>` and `^` align left, right and center, with odd spare
padding on the right for center. A single fill scalar may precede alignment,
excluding control characters, braces, double quotes and backslashes. Width
and precision each use one to ten ASCII digits fitting `u32`. The largest
`u32` precision is reserved for omitted precision.

Width or alignment alone pads Display text, defaulting to left alignment.
Numeric conversions default to right alignment. `+` requests a positive
sign, `0` requires nonzero width and pads after sign and prefix. It cannot
combine with explicit alignment. Decimal sign and zero flags require
`core::fmt::Number`. Modes `b`, `o`, `x` and `X` require `Radix`, preserve
the integer's bit width for negative values and allow the `#` base prefix.
Precision and scientific `e` or `E` require `Real`. Precision counts digits
after the decimal point, rounding ties to even. Debug `?` stands alone.
Incompatible types and malformed flags fail before execution. The compiler
selects Core helpers independently of local module names. There
is no `\{` escape, `fr` prefix or separate `${...}` interpolation form.

Each occurrence reads its name once and immediately formats it, from left to
right. The next name is read only after the previous formatting call returns.
Reading a static can initialize it; repeated names are read again, not captured
once on entry to the string. For example, `"{first}{STATE}"` observes an update to
STATE made by `first`'s Display implementation. Traps, cancellation and stack
exhaustion skip later reads and formatting; completed effects are not rolled back.
Display/Debug implementations may themselves contain interpolation.

When migrating expression holes, preserve this order rather than hoisting every
expression ahead of formatting. If creating `second` must happen after formatting
`first`, use an intermediate rendered string:

```kgr
val first = make_first();
val rendered = "{first}";
val second = make_second();
val message = "{rendered}: {second:?}";
```

Keep bindings inside their original branch or argument-evaluation position.
Propagation and early return belong in those explicit expressions/statements;
they still skip subsequent work and preserve completed effects.

Interpolation is a runtime expression and is outside the scalar const-safe subset.
Standard formatting traits remain static protocols; this feature adds no dynamic
standard-trait interface type. Literal and formatted pieces are collected and
joined into a buffer reserved from their combined byte length, avoiding repeated
copying of an accumulated prefix. Result text is not a locale-sensitive or stable
serialization format. Parser depth, diagnostics and cancellation limits apply.


Repeat arrays `[value; count]` evaluate both operands once from left to right.
All positions share any referenced object. For distinct objects, import
`core::array` and use `array::from_fn(count, |i| Cell { value: i })`.
See [the value contract](value-semantics.md#repeat-arrays-and-bulk-replacement).

## Async syntax

Parsing, type checking, cold script Future factories and interpreted `.await` are
implemented, including ordinary for-body awaits and generic Fn calls. The
[async executable contracts](../architecture/async.md#executable-contracts)
define the checked handoff.

Reserved `async fn`, explicit `async |args| body` / `async || body`, `async { body }`
and postfix `.await` are explicit source forms. Async calls and blocks return cold
Future values; ordinary closures never infer async. Await is allowed in an async
body, including ordinary for-loop bodies, but not in a nested ordinary closure.
Async iterator syntax is not supported.

`.await` accepts the installed `Future<T>` and `Task<T>` storage roles and returns
`T`. Future is single-drive; Task observes an independently scheduled execution
and permits repeated and multiple awaits of its cached outcome. Expected types
constrain the completed output without forcing the operand to be a Future.
Aliases retain their declared role; a similarly named user type is not awaitable.

The written result of `async fn f(...) -> T` is the completed body result; its
ordinary callable signature returns the installed `Future<T>`. An explicit async
closure follows the same rule and implements ordinary `Fn(A) -> Future<T>`. Return
and `?` check the nearest callable body's completed result, with no automatic
flattening of a Future-valued result. `.await` shares postfix precedence with
calls, fields, indexing and `?`; `read().await?` propagates the awaited result.
General async trait methods remain unsupported even though parser recovery retains
the modifier. An inherent async method is an ordinary Future-producing callable.

An async block constructs `Future<T>` directly, even in synchronous code; it is
not a callable factory. Its tail expression and explicit returns infer `T`, and a
contextual `Future<T>` supplies the completed result type. An empty body produces
`Future<()>`. Captures follow ordinary closures: scalar values remain values,
shared objects remain shared and writable captured bindings retain shared slots.
Creation captures the environment but executes none of the body. Capture/allocation
can fail; surrounding expressions retain left-to-right, once-only evaluation.

```text
val factory = async || read().await; // fn() -> Future<T>, repeatable
val pending = async { read().await }; // Future<T>, cold and one-shot
val nested = async { read() };        // Future<Future<T>>, no flattening
```

`return` and `?` target the block's completed output, never its enclosing function.
`break` and `continue` cannot cross its boundary; loops inside it work normally.
Aliases share one-shot Future state: a repeated await traps. Discarding an unstarted
block runs no body effects. Generation pinning, scoped-host capture rejection,
GC roots, cancellation and candidate/static-initialization restrictions are the
same as other cold Futures. The existing `unused_binding` lint covers unread
Future bindings; discarded expression statements do not currently have a separate
must-use diagnostic, for blocks or other Future constructors.

Async parameters are retained in the cold Future, even when the body has no await.
Known scoped host parameter types are rejected at the parameter declaration,
including annotated/contextually typed async closure parameters. Executable checks
and runtime graph validation remain responsible for concrete generic applications
and mutable values whose reachable state cannot be proved safe statically.
