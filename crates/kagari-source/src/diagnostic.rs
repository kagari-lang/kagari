use std::{
    fmt::{self, Display, Formatter},
    sync::Arc,
};

use kagari_base::{identity::definition::DefinitionId, span::Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// The parameter selected by checking, independent of any source revision.
/// Resolve its declaration in the snapshot that presents the diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterOrigin {
    /// Canonical identity of the selected function or method.
    pub definition: DefinitionId,
    /// Zero-based position in the declaration, including any receiver.
    pub ordinal: usize,
    /// Display type of a known receiver for a signature without authored source.
    pub receiver: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticKind {
    InvalidLanguageRole {
        role: String,
        reason: String,
    },
    AmbiguousImport {
        path: String,
    },
    ImportNotPublic {
        path: String,
    },
    UnexpectedToken,
    ExpectedTopLevelItem,
    ExpectedModuleKeyword,
    ExpectedModuleName,
    ExpectedModuleBodyStart,
    ExpectedUseKeyword,
    ExpectedUseTree,
    ExpectedUseAlias,
    ExpectedPath,
    ExpectedTraitKeyword,
    ExpectedTraitName,
    ExpectedImplKeyword,
    ExpectedImplBodyStart,
    ExpectedForKeyword,
    ExpectedGenericParameterName,
    ExpectedWherePredicateSeparator,
    ExpectedFunctionKeyword,
    ExpectedConstKeyword,
    ExpectedStructKeyword,
    ExpectedEnumKeyword,
    ExpectedTraitBodyStart,
    ExpectedBindingKeyword,
    ExpectedFunctionName,
    ExpectedConstName,
    ExpectedStructName,
    ExpectedEnumName,
    ExpectedFieldName,
    ExpectedVariantName,
    ExpectedElseBranch,
    ExpectedFunctionParameterListStart,
    ExpectedFunctionParameterListEnd,
    ExpectedClosingParen,
    ExpectedClosingBracket,
    ExpectedParameterName,
    ExpectedParameterTypeSeparator,
    ExpectedFieldTypeSeparator,
    ExpectedStructLiteralBodyStart,
    RepeatedConstructorTypeArguments,
    UnexpectedCollectionSeparator,
    ExpectedMatchBodyStart,
    ExpectedMatchPattern,
    ExpectedMatchArmArrow,
    ExpectedType,
    ExpectedBindingName,
    ExpectedAssignmentOperator,
    ExpectedFieldBinding,
    ExpectedConstInitializer,
    ExpectedFunctionBodyStart,
    ExpectedStructBodyStart,
    ExpectedEnumBodyStart,
    ExpectedBlockEnd,
    ExpectedStatementTerminator,
    ExpectedExpression,
    MissingFunctionName,
    UnknownName {
        name: String,
    },
    InvalidDerive {
        reason: &'static str,
    },
    InvalidTestDeclaration {
        reason: &'static str,
    },
    UnknownAttribute {
        name: String,
    },
    UnsupportedAttribute {
        name: String,
    },
    UnsupportedSyntax {
        feature: &'static str,
    },
    InvalidGlobTarget {
        path: String,
    },
    GenericHostType {
        name: String,
    },
    DuplicateImport {
        name: String,
    },
    UnknownTypeAnnotation {
        type_name: String,
    },
    InvalidNumericCast {
        from: String,
        to: String,
    },
    UnavailableHostDeclarations {
        reason: Arc<str>,
    },
    InvalidNativeSignature {
        function: String,
        binding: String,
    },
    InvalidCallTarget {
        type_name: String,
    },

    AwaitOutsideAsync,
    InvalidAwaitOperand {
        type_name: String,
    },
    InvalidValueTarget {
        name: String,
    },
    InvalidTraitReference {
        trait_name: String,
        reason: &'static str,
    },
    InvalidTypeAlias {
        name: String,
        reason: String,
    },
    InvalidAssociatedType {
        name: String,
        reason: String,
    },
    InvalidAssociatedConst {
        name: String,
        reason: String,
    },
    InvalidIndexTarget {
        type_name: String,
        key_mismatch: Option<(String, String)>,
    },
    InvalidForIterable {
        type_name: String,
    },
    BreakValueOutsideLoopExpression,
    BreakValueTypeMismatch {
        expected: String,
        found: String,
    },
    DuplicateDeclaration {
        name: String,
    },
    DuplicateField {
        struct_name: String,
        name: String,
    },
    DuplicateVariant {
        enum_name: String,
        name: String,
    },
    DuplicateMethod {
        owner: String,
        name: String,
    },
    AmbiguousMethod {
        name: String,
    },
    UnknownType {
        type_name: String,
        function_name: String,
        position: TypePosition,
    },
    UnknownConstType {
        const_name: String,
        type_name: String,
    },
    InvalidConstInitializer {
        const_name: String,
        reason: String,
    },
    InvalidLiteral {
        reason: String,
    },
    PatternTypeMismatch {
        expected: String,
        found: String,
    },
    ConstCycle {
        const_name: String,
    },
    CallArityMismatch {
        function_name: String,
        expected: usize,
        found: usize,
    },
    ArgumentTypeMismatch {
        function_name: String,
        parameter_name: String,
        expected: String,
        found: String,
        origin: Option<Box<ParameterOrigin>>,
        /// An unquoted decimal spelling checked against the expected integer type.
        numeric_replacement: Option<String>,
    },
    StandardConstraintNotSatisfied {
        type_name: String,
        constraint: String,
        reason: String,
    },
    InvalidAssignmentTarget {
        reason: String,
    },
    CompoundAssignmentToHostField,
    InvalidHostStorage {
        type_name: String,
    },
    AssignmentTypeMismatch {
        expected: String,
        found: String,
    },
    ConditionTypeMismatch {
        context: &'static str,
        found: String,
    },
    BinaryOperandTypeMismatch {
        operator: &'static str,
        expected: String,
        lhs: String,
        rhs: String,
    },
    UnaryOperandTypeMismatch {
        operator: &'static str,
        expected: String,
        found: String,
    },
    ArrayElementTypeMismatch {
        expected: String,
        found: String,
    },
    InvalidStructInitializer {
        struct_name: String,
        reason: String,
    },
    InvalidValueStruct {
        name: String,
        reason: &'static str,
    },
    UnknownTrait {
        trait_name: String,
    },
    InvalidBoundTarget {
        name: String,
    },
    CannotInferGenericArgument {
        function_name: String,
        parameter: String,
    },
    GenericBoundNotSatisfied {
        type_name: String,
        trait_name: String,
    },
    CompileLimitExceeded {
        resource: &'static str,
        limit: usize,
    },
    UnresolvedConcreteType {
        type_name: String,
    },
    InvalidTraitImpl {
        trait_name: String,
        type_name: String,
        reason: String,
    },
    InvalidInterfaceType {
        trait_name: String,
        reason: String,
    },
    TraitMethodMismatch {
        trait_name: String,
        method_name: String,
        reason: String,
    },
    IfBranchTypeMismatch {
        expected: String,
        found: String,
    },
    MatchArmTypeMismatch {
        expected: String,
        found: String,
    },
    NonExhaustiveEnumMatch {
        enum_name: String,
        uncovered_variants: Vec<String>,
    },
    ReturnTypeMismatch {
        function_name: String,
        expected: String,
        found: String,
    },
    BindingElseMustDiverge,
    BreakOutsideLoop,
    ContinueOutsideLoop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypePosition {
    Parameter,
    Return,
}

/// Additional producer facts. Local ranges are relative to the same logical
/// module as the diagnostic. Selected members have their own defining module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evidence<S = Span> {
    Related(S),
    Member(DefinitionId),
    Spelling(String),
    /// This collection stopped retaining diagnostics at its producer's budget.
    Truncated,
    /// Insertion after the final arm or the opening brace of an empty match.
    MatchFallback {
        insertion: S,
        needs_comma: bool,
    },
}

impl<S: Copy> Evidence<S> {
    /// Project only local positions. Symbols and spellings are source-independent.
    pub fn map_site<T>(&self, map: impl FnOnce(S) -> Option<T>) -> Option<Evidence<T>> {
        Some(match self {
            Self::Related(site) => Evidence::Related(map(*site)?),
            Self::MatchFallback {
                insertion,
                needs_comma,
            } => Evidence::MatchFallback {
                insertion: map(*insertion)?,
                needs_comma: *needs_comma,
            },
            Self::Member(field) => Evidence::Member(field.clone()),
            Self::Spelling(replacement) => Evidence::Spelling(replacement.clone()),
            Self::Truncated => Evidence::Truncated,
        })
    }

    pub fn local_site(&self) -> Option<S> {
        match self {
            Self::Related(site)
            | Self::MatchFallback {
                insertion: site, ..
            } => Some(*site),
            Self::Member(_) | Self::Spelling(_) | Self::Truncated => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub kind: DiagnosticKind,
    pub span: Option<Span>,
    pub evidence: Option<Box<Evidence>>,
}

impl Diagnostic {
    pub fn error(kind: DiagnosticKind) -> Self {
        Self {
            severity: Severity::Error,
            kind,
            span: None,
            evidence: None,
        }
    }

    /// Report that a diagnostic collection budget excluded at least one finding.
    pub fn truncation(resource: &'static str, limit: usize) -> Self {
        Self {
            evidence: Some(Box::new(Evidence::Truncated)),
            ..Self::error(DiagnosticKind::CompileLimitExceeded { resource, limit })
        }
    }

    /// Other compilation limits share the code but do not imply lost findings.
    pub fn is_truncation(&self) -> bool {
        matches!(self.evidence.as_deref(), Some(Evidence::Truncated))
    }

    pub fn with_span(mut self, span: Span) -> Self {
        self.span = Some(span);
        self
    }

    /// Attach the other site of a local conflict, such as a first declaration.
    pub fn with_related(mut self, span: Span) -> Self {
        self.evidence = Some(Box::new(Evidence::Related(span)));
        self
    }

    pub fn related(&self) -> Option<Span> {
        match self.evidence.as_deref()? {
            Evidence::Related(span) => Some(*span),
            _ => None,
        }
    }

    /// Record the checked field or variant independently of the declaration's current revision.
    pub fn with_member(mut self, field: DefinitionId) -> Self {
        self.evidence = Some(Box::new(Evidence::Member(field)));
        self
    }

    /// Replace the spelling named by this diagnostic at its primary location.
    pub fn with_spelling(mut self, replacement: String) -> Self {
        self.evidence = Some(Box::new(Evidence::Spelling(replacement)));
        self
    }
}

impl Display for DiagnosticKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::AmbiguousImport { path } => write!(f, "ambiguous import `{path}`"),
            Self::ImportNotPublic { path } => {
                write!(f, "import `{path}` does not name a public item")
            }
            Self::UnexpectedToken => write!(f, "unexpected token"),
            Self::ExpectedTopLevelItem => write!(
                f,
                "expected top-level item (`use`, `mod`, `fn`, `const`, `struct`, `enum`, `trait`, or `impl`)"
            ),
            Self::ExpectedModuleKeyword => write!(f, "expected `mod`"),
            Self::ExpectedModuleName => write!(f, "expected module name"),
            Self::ExpectedModuleBodyStart => write!(f, "expected `{{` to start module body"),
            Self::ExpectedUseKeyword => write!(f, "expected `use`"),
            Self::ExpectedUseTree => write!(f, "expected import path or import group"),
            Self::ExpectedUseAlias => write!(f, "expected import alias"),
            Self::ExpectedPath => write!(f, "expected path"),
            Self::ExpectedTraitKeyword => write!(f, "expected `trait`"),
            Self::ExpectedTraitName => write!(f, "expected trait name"),
            Self::ExpectedImplKeyword => write!(f, "expected `impl`"),
            Self::ExpectedImplBodyStart => write!(f, "expected `{{` to start impl body"),
            Self::ExpectedForKeyword => write!(f, "expected `for`"),
            Self::ExpectedGenericParameterName => write!(f, "expected generic parameter name"),
            Self::ExpectedWherePredicateSeparator => {
                write!(f, "expected `:` after where predicate name")
            }
            Self::ExpectedFunctionKeyword => write!(f, "expected `fn`"),
            Self::ExpectedConstKeyword => write!(f, "expected `const`"),
            Self::ExpectedStructKeyword => write!(f, "expected `struct`"),
            Self::ExpectedEnumKeyword => write!(f, "expected `enum`"),
            Self::ExpectedTraitBodyStart => write!(f, "expected `{{` to start trait body"),
            Self::ExpectedBindingKeyword => write!(f, "expected `val` or `var`"),
            Self::ExpectedFunctionName => write!(f, "expected function name"),
            Self::ExpectedConstName => write!(f, "expected const name"),
            Self::ExpectedStructName => write!(f, "expected struct name"),
            Self::ExpectedEnumName => write!(f, "expected enum name"),
            Self::ExpectedFieldName => write!(f, "expected field name"),
            Self::ExpectedVariantName => write!(f, "expected variant name"),
            Self::ExpectedElseBranch => write!(f, "expected `if` or block after `else`"),
            Self::ExpectedFunctionParameterListStart => {
                write!(f, "expected `(` after function name")
            }
            Self::ExpectedFunctionParameterListEnd => {
                write!(f, "expected `)` after parameters")
            }
            Self::ExpectedClosingParen => write!(f, "expected `)`"),
            Self::ExpectedClosingBracket => write!(f, "expected `]`"),
            Self::ExpectedParameterName => write!(f, "expected parameter name"),
            Self::ExpectedParameterTypeSeparator => {
                write!(f, "expected `:` after parameter name")
            }
            Self::ExpectedFieldTypeSeparator => write!(f, "expected `:` after field name"),
            Self::RepeatedConstructorTypeArguments => write!(
                f,
                "constructor type arguments were already supplied on the owner; remove the second argument list"
            ),
            Self::UnexpectedCollectionSeparator => {
                write!(f, "unexpected `::` before collection type arguments")
            }
            Self::ExpectedStructLiteralBodyStart => {
                write!(f, "expected `{{` to start struct literal")
            }
            Self::ExpectedMatchBodyStart => write!(f, "expected `{{` to start match body"),
            Self::ExpectedMatchPattern => write!(f, "expected match pattern"),
            Self::ExpectedMatchArmArrow => write!(f, "expected `=>` after match pattern"),
            Self::ExpectedType => write!(f, "expected type path, array, tuple, or function type"),
            Self::ExpectedBindingName => write!(f, "expected binding name"),
            Self::ExpectedAssignmentOperator => write!(f, "expected `=` in assignment"),
            Self::ExpectedFieldBinding => write!(f, "expected `val` or `var` before field name"),
            Self::ExpectedConstInitializer => write!(f, "expected `=` after const name"),
            Self::ExpectedFunctionBodyStart => {
                write!(f, "expected `{{` to start function body")
            }
            Self::ExpectedStructBodyStart => {
                write!(f, "expected `{{` or `;` after struct header")
            }
            Self::ExpectedEnumBodyStart => write!(f, "expected `{{` to start enum body"),
            Self::ExpectedBlockEnd => write!(f, "expected `}}` to end block"),
            Self::ExpectedStatementTerminator => write!(f, "expected `;` after statement"),
            Self::ExpectedExpression => write!(f, "expected expression"),
            Self::MissingFunctionName => write!(f, "missing function name"),
            Self::UnknownName { name } => write!(f, "unknown name `{name}`"),
            Self::InvalidLanguageRole { role, reason } => {
                write!(f, "invalid language role `{role}`: {reason}")
            }
            Self::InvalidDerive { reason } => write!(f, "invalid derive request: {reason}"),
            Self::InvalidTestDeclaration { reason } => {
                write!(f, "invalid test declaration: {reason}")
            }
            Self::UnknownAttribute { name } => write!(f, "unknown attribute `#[{name}]`"),
            Self::UnsupportedAttribute { name } => {
                write!(f, "attribute `#[{name}]` has no compiler behavior yet")
            }
            Self::UnsupportedSyntax { feature } => {
                write!(f, "cannot execute {feature} yet")
            }
            Self::InvalidGlobTarget { path } => {
                write!(f, "wildcard import target `{path}` is not a module")
            }
            Self::GenericHostType { name } => {
                write!(f, "host struct `{name}` cannot declare generic parameters")
            }
            Self::DuplicateImport { name } => {
                write!(f, "import `{name}` conflicts with another declaration")
            }
            Self::UnknownTypeAnnotation { type_name } => {
                write!(f, "unknown type annotation `{type_name}`")
            }
            Self::InvalidNumericCast { from, to } => write!(f, "cannot cast {from} to {to}"),
            Self::UnavailableHostDeclarations { reason } => f.write_str(reason),
            Self::InvalidNativeSignature { function, binding } => write!(
                f,
                "native declaration `{function}` does not match engine binding `{binding}`"
            ),
            Self::InvalidCallTarget { type_name } => {
                write!(f, "value of type `{type_name}` cannot be called")
            }

            Self::AwaitOutsideAsync => write!(
                f,
                "`.await` requires an async function, async closure or async block"
            ),
            Self::InvalidAwaitOperand { type_name } => {
                write!(
                    f,
                    "value of type `{type_name}` is not an awaitable Future or Task"
                )
            }
            Self::InvalidValueTarget { name } => write!(f, "`{name}` is not a value expression"),
            Self::InvalidTraitReference { trait_name, reason } => {
                write!(f, "invalid trait reference `{trait_name}`: {reason}")
            }
            Self::InvalidTypeAlias { name, reason } => {
                write!(f, "invalid type alias `{name}`: {reason}")
            }
            Self::InvalidAssociatedType { name, reason } => {
                write!(f, "invalid associated type `{name}`: {reason}")
            }
            Self::InvalidAssociatedConst { name, reason } => {
                write!(f, "invalid associated constant `{name}`: {reason}")
            }
            Self::InvalidIndexTarget {
                type_name,
                key_mismatch,
            } => {
                write!(f, "invalid index for type `{type_name}`")?;
                if let Some((expected, found)) = key_mismatch {
                    write!(f, ", expected `{expected}`, found `{found}`")?;
                }
                Ok(())
            }
            Self::InvalidForIterable { type_name } => {
                write!(f, "type `{type_name}` cannot be iterated by for")
            }
            Self::BreakValueOutsideLoopExpression => {
                write!(f, "break value requires a loop expression")
            }
            Self::BreakValueTypeMismatch { expected, found } => {
                write!(
                    f,
                    "break value type mismatch: expected `{expected}`, found `{found}`"
                )
            }
            Self::DuplicateDeclaration { name } => write!(f, "ambiguous declaration `{name}`"),
            Self::DuplicateField { struct_name, name } => {
                write!(f, "duplicate field `{struct_name}.{name}`")
            }
            Self::DuplicateVariant { enum_name, name } => {
                write!(f, "duplicate variant `{enum_name}::{name}`")
            }
            Self::DuplicateMethod { owner, name } => write!(f, "duplicate method `{owner}.{name}`"),
            Self::AmbiguousMethod { name } => write!(f, "multiple trait methods match `{name}`"),
            Self::UnknownType {
                type_name,
                function_name,
                position: TypePosition::Parameter,
            } => write!(
                f,
                "unknown parameter type `{type_name}` in function `{function_name}`"
            ),
            Self::UnknownType {
                type_name,
                function_name,
                position: TypePosition::Return,
            } => write!(
                f,
                "unknown return type `{type_name}` in function `{function_name}`"
            ),
            Self::UnknownConstType {
                const_name,
                type_name,
            } => write!(
                f,
                "unknown const type `{type_name}` in const `{const_name}`"
            ),
            Self::InvalidLiteral { reason } => write!(f, "invalid literal: {reason}"),
            Self::PatternTypeMismatch { expected, found } => write!(
                f,
                "pattern type mismatch: expected `{expected}`, found `{found}`"
            ),
            Self::InvalidConstInitializer { const_name, reason } => {
                write!(
                    f,
                    "invalid const initializer in const `{const_name}`: {reason}"
                )
            }
            Self::ConstCycle { const_name } => {
                write!(f, "cyclic const dependency involving `{const_name}`")
            }

            Self::CallArityMismatch {
                function_name,
                expected,
                found,
            } => write!(
                f,
                "call arity mismatch in `{function_name}`: expected {expected} arguments, found {found}"
            ),

            Self::ArgumentTypeMismatch {
                function_name,
                parameter_name,
                expected,
                found,
                ..
            } => write!(
                f,
                "argument type mismatch for parameter `{parameter_name}` in `{function_name}`: expected `{expected}`, found `{found}`"
            ),
            Self::StandardConstraintNotSatisfied {
                type_name,
                constraint,
                reason,
            } => write!(
                f,
                "type `{type_name}` does not satisfy standard constraint `{constraint}`: {reason}"
            ),
            Self::InvalidAssignmentTarget { reason } => {
                write!(f, "invalid assignment target: {reason}")
            }
            Self::CompoundAssignmentToHostField => f.write_str(
                "compound assignment is not supported on Host fields; for a writable field, \
                 use explicit read-compute-write (for example, `world.tick = world.tick + 1`), \
                 which performs two independent accesses. Use a Host method for an atomic update",
            ),
            Self::InvalidHostStorage { type_name } => write!(
                f,
                "cannot store Host handle `{type_name}` in Script storage, even inside a tuple"
            ),
            Self::AssignmentTypeMismatch { expected, found } => write!(
                f,
                "assignment type mismatch: expected `{expected}`, found `{found}`"
            ),
            Self::ConditionTypeMismatch { context, found } => write!(
                f,
                "{context} condition type mismatch: expected `bool`, found `{found}`"
            ),
            Self::BinaryOperandTypeMismatch {
                operator,
                expected,
                lhs,
                rhs,
            } => write!(
                f,
                "binary operator `{operator}` expects {expected} operands, found `{lhs}` and `{rhs}`"
            ),
            Self::UnaryOperandTypeMismatch {
                operator,
                expected,
                found,
            } => write!(
                f,
                "unary operator `{operator}` expects {expected} operand, found `{found}`"
            ),
            Self::ArrayElementTypeMismatch { expected, found } => write!(
                f,
                "array element type mismatch: expected `{expected}`, found `{found}`"
            ),
            Self::InvalidStructInitializer {
                struct_name,
                reason,
            } => write!(
                f,
                "invalid struct initializer for `{struct_name}`: {reason}"
            ),
            Self::InvalidValueStruct { name, reason } => {
                write!(f, "invalid value struct `{name}`: {reason}")
            }
            Self::UnknownTrait { trait_name } => write!(f, "unknown trait `{trait_name}`"),
            Self::UnresolvedConcreteType { type_name } => write!(
                f,
                "code generation requires a concrete type, found `{type_name}`"
            ),
            Self::CannotInferGenericArgument {
                function_name,
                parameter,
            } => write!(
                f,
                "cannot infer generic argument `{parameter}` for `{function_name}`"
            ),
            Self::GenericBoundNotSatisfied {
                type_name,
                trait_name,
            } => write!(f, "type `{type_name}` does not satisfy `{trait_name}`"),
            Self::CompileLimitExceeded { resource, limit } => {
                write!(f, "compile limit exceeded: {resource} (limit {limit})")
            }
            Self::InvalidBoundTarget { name } => {
                write!(f, "bound target `{name}` must name a generic parameter")
            }
            Self::InvalidTraitImpl {
                trait_name,
                type_name,
                reason,
            } => write!(
                f,
                "invalid impl of trait `{trait_name}` for `{type_name}`: {reason}"
            ),
            Self::InvalidInterfaceType { trait_name, reason } => write!(
                f,
                "trait `{trait_name}` cannot be used as an interface type: {reason}"
            ),
            Self::TraitMethodMismatch {
                trait_name,
                method_name,
                reason,
            } => write!(
                f,
                "trait method `{trait_name}.{method_name}` mismatch: {reason}"
            ),
            Self::IfBranchTypeMismatch { expected, found } => write!(
                f,
                "if branch type mismatch: expected `{expected}`, found `{found}`; supply a result type for interface conversion"
            ),
            Self::MatchArmTypeMismatch { expected, found } => write!(
                f,
                "match arm type mismatch: expected `{expected}`, found `{found}`; supply a result type for interface conversion"
            ),
            Self::NonExhaustiveEnumMatch {
                enum_name,
                uncovered_variants,
            } => write!(
                f,
                "non-exhaustive match on `{enum_name}`: uncovered values of {}",
                uncovered_variants.join(", ")
            ),
            Self::ReturnTypeMismatch {
                function_name,
                expected,
                found,
            } => write!(
                f,
                "return type mismatch in function `{function_name}`: expected `{expected}`, found `{found}`"
            ),
            Self::BindingElseMustDiverge => {
                write!(f, "binding `else` block must not complete normally")
            }
            Self::BreakOutsideLoop => write!(f, "`break` used outside of a loop"),
            Self::ContinueOutsideLoop => write!(f, "`continue` used outside of a loop"),
        }
    }
}

impl Display for Diagnostic {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.span {
            Some(span) => write!(
                f,
                "{:?}: {} at {}..{}",
                self.severity, self.kind, span.start, span.end
            ),
            None => write!(f, "{:?}: {}", self.severity, self.kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DiagnosticKind, TypePosition};

    #[test]
    fn diagnostic_kinds_expose_stable_codes() {
        assert_eq!(DiagnosticKind::ExpectedBindingKeyword.code(), "E0023");
        assert_eq!(
            DiagnosticKind::DuplicateDeclaration {
                name: "main".to_owned()
            }
            .code(),
            "E0108"
        );
        assert_eq!(
            DiagnosticKind::UnknownType {
                type_name: "Missing".to_owned(),
                function_name: "main".to_owned(),
                position: TypePosition::Return,
            }
            .code(),
            "E0113"
        );
    }
}
