//! Compiler diagnostic identities. Lint, operational and runtime codes belong
//! to their respective owners. Numeric ranges do not determine the category.
use crate::diagnostic::DiagnosticKind;

/// An allocated compiler error or warning, independent of its severity at display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ErrorCode(&'static str);

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCategory {
    Syntax,
    Resolution,
    Type,
    ControlFlow,
    Interop,
    Lowering,
}

/// Stable identity and a short heading shared by tools and the handbook.
/// The code also names the corresponding Markdown file.
#[derive(Debug)]
pub struct ErrorSpec {
    pub code: ErrorCode,
    pub slug: &'static str,
    pub category: ErrorCategory,
    pub title: &'static str,
    #[cfg(feature = "diagnostic-help")]
    explanation: &'static str,
}

#[cfg(feature = "diagnostic-help")]
impl ErrorSpec {
    /// Return the explanation and examples for this compiler rule.
    pub fn explanation(&self) -> &'static str {
        self.explanation
    }
}

/// Find a code (including a lowercase prefix) or an exact, case-sensitive slug.
pub fn lookup(query: &str) -> Option<&'static ErrorSpec> {
    ALL.iter()
        .find(|spec| spec.code.as_str().eq_ignore_ascii_case(query) || spec.slug == query)
}

macro_rules! registry {
    ($($code:ident $category:ident $kind:ident $({ $rest:tt })? => $slug:literal, $title:literal;)*) => {
        $(
            const $code: ErrorSpec = ErrorSpec {
                code: ErrorCode(stringify!($code)),
                category: ErrorCategory::$category,
                slug: $slug,
                title: $title,
                #[cfg(feature = "diagnostic-help")]
                explanation: include_str!(concat!("error_codes/explanations/", stringify!($code), ".md")),
            };
        )*

        /// The complete language registry in allocation order.
        pub static ALL: &[ErrorSpec] = &[$($code,)*];

        impl DiagnosticKind {
            /// Identify the rule from the typed cause before formatting the instance.
            pub fn spec(&self) -> &'static ErrorSpec {
                match self {
                    $(Self::$kind $({ $rest })? => &$code,)*
                }
            }

            /// The canonical short code for this occurrence.
            pub fn code(&self) -> &'static str {
                self.spec().code.as_str()
            }
        }
    };
}

registry! {
    E0001 Syntax UnexpectedToken => "unexpected-token", "Unexpected token";
    E0002 Syntax ExpectedTopLevelItem => "expected-top-level-item", "Expected a top-level declaration";
    E0003 Syntax ExpectedModuleKeyword => "expected-module-keyword", "Expected module keyword";
    E0004 Syntax ExpectedModuleName => "expected-module-name", "Expected module name";
    E0005 Syntax ExpectedModuleBodyStart => "expected-module-body-start", "Expected module body start";
    E0006 Syntax ExpectedUseKeyword => "expected-use-keyword", "Expected use keyword";
    E0007 Syntax ExpectedUseTree => "expected-use-tree", "Expected use tree";
    E0008 Syntax ExpectedUseAlias => "expected-use-alias", "Expected use alias";
    E0009 Syntax ExpectedPath => "expected-path", "Expected path";
    E0010 Syntax ExpectedTraitKeyword => "expected-trait-keyword", "Expected trait keyword";
    E0011 Syntax ExpectedTraitName => "expected-trait-name", "Expected trait name";
    E0012 Syntax ExpectedExpression => "expected-expression", "Expected an expression";
    E0013 Syntax ExpectedImplKeyword => "expected-impl-keyword", "Expected impl keyword";
    E0014 Syntax ExpectedImplBodyStart => "expected-impl-body-start", "Expected impl body start";
    E0015 Syntax ExpectedForKeyword => "expected-for-keyword", "Expected for keyword";
    E0016 Syntax ExpectedGenericParameterName => "expected-generic-parameter-name", "Expected generic parameter name";
    E0017 Syntax ExpectedWherePredicateSeparator => "expected-where-predicate-separator", "Expected where predicate separator";
    E0018 Syntax ExpectedFunctionKeyword => "expected-function-keyword", "Expected function keyword";
    E0019 Syntax ExpectedConstKeyword => "expected-const-keyword", "Expected const keyword";
    E0020 Syntax ExpectedStructKeyword => "expected-struct-keyword", "Expected struct keyword";
    E0021 Syntax ExpectedEnumKeyword => "expected-enum-keyword", "Expected enum keyword";
    E0022 Syntax ExpectedTraitBodyStart => "expected-trait-body-start", "Expected trait body start";
    E0023 Syntax ExpectedBindingKeyword => "expected-binding-keyword", "Expected binding keyword";
    E0027 Syntax ExpectedFunctionName => "expected-function-name", "Expected function name";
    E0028 Syntax ExpectedConstName => "expected-const-name", "Expected const name";
    E0029 Syntax ExpectedStructName => "expected-struct-name", "Expected struct name";
    E0030 Syntax ExpectedEnumName => "expected-enum-name", "Expected enum name";
    E0031 Syntax ExpectedFieldName => "expected-field-name", "Expected field name";
    E0032 Syntax ExpectedVariantName => "expected-variant-name", "Expected variant name";
    E0035 Syntax ExpectedElseBranch => "expected-else-branch", "Expected a block or another if after else";
    E0038 Syntax ExpectedFunctionParameterListStart => "expected-function-parameter-list-start", "Expected function parameter list start";
    E0039 Syntax ExpectedFunctionParameterListEnd => "expected-function-parameter-list-end", "Expected function parameter list end";
    E0040 Syntax ExpectedClosingParen => "expected-closing-paren", "Expected a closing parenthesis";
    E0041 Syntax ExpectedClosingBracket => "expected-closing-bracket", "Expected a closing bracket";
    E0042 Syntax ExpectedParameterName => "expected-parameter-name", "Expected parameter name";
    E0043 Syntax ExpectedParameterTypeSeparator => "expected-parameter-type-separator", "Expected parameter type separator";
    E0044 Syntax ExpectedFieldTypeSeparator => "expected-field-type-separator", "Expected field type separator";
    E0045 Syntax ExpectedStructLiteralBodyStart => "expected-struct-literal-body-start", "Expected struct literal body start";
    E0046 Syntax RepeatedConstructorTypeArguments => "repeated-constructor-type-arguments", "Constructor type arguments specified twice";
    E0047 Syntax ExpectedMatchBodyStart => "expected-match-body-start", "Expected match body start";
    E0048 Syntax ExpectedMatchPattern => "expected-match-pattern", "Expected match pattern";
    E0049 Syntax ExpectedMatchArmArrow => "expected-match-arm-arrow", "Expected an arrow after the match pattern";
    E0050 Syntax ExpectedType => "expected-type", "Expected type";
    E0051 Syntax ExpectedBindingName => "expected-binding-name", "Expected binding name";
    E0052 Syntax ExpectedAssignmentOperator => "expected-assignment-operator", "Expected assignment operator";
    E0053 Syntax ExpectedFieldBinding => "expected-field-binding", "Expected field binding";
    E0054 Syntax ExpectedConstInitializer => "expected-const-initializer", "Expected const initializer";
    E0055 Syntax ExpectedFunctionBodyStart => "expected-function-body-start", "Expected function body start";
    E0056 Syntax ExpectedStructBodyStart => "expected-struct-body-start", "Expected struct body start";
    E0057 Syntax ExpectedBlockEnd => "expected-block-end", "Expected block end";
    E0058 Syntax ExpectedStatementTerminator => "expected-statement-terminator", "Expected a semicolon after the statement";
    E0059 Syntax UnknownAttribute { .. } => "unknown-attribute", "Unknown attribute";
    E0060 Syntax UnsupportedAttribute { .. } => "unsupported-attribute", "Unsupported attribute";
    E0061 Syntax UnsupportedSyntax { .. } => "unsupported-syntax", "Unsupported syntax";
    E0062 Syntax ExpectedEnumBodyStart => "expected-enum-body-start", "Expected enum body start";
    E0063 Syntax InvalidDerive { .. } => "invalid-derive", "Invalid derive request";
    E0064 Syntax InvalidTestDeclaration { .. } => "invalid-test-declaration", "Invalid test declaration";
    E0065 Syntax UnexpectedCollectionSeparator => "unexpected-collection-separator", "Unexpected `::` before collection type arguments";

    E0101 Resolution UnknownName { .. } => "unknown-name", "Name not found in this scope";
    E0102 Resolution AmbiguousImport { .. } => "ambiguous-import", "Ambiguous import";
    E0103 Resolution ImportNotPublic { .. } => "import-not-public", "Import refers to a private item";
    E0104 Resolution MissingFunctionName => "missing-function-name", "Missing function name";
    E0105 Resolution InvalidGlobTarget { .. } => "invalid-glob-target", "Wildcard import requires a module";
    E0106 Resolution DuplicateImport { .. } => "duplicate-import", "Duplicate import";
    E0107 Resolution UnknownTypeAnnotation { .. } => "unknown-type-annotation", "Unknown type in annotation";
    E0108 Resolution DuplicateDeclaration { .. } => "duplicate-declaration", "Name declared more than once";
    E0109 Resolution DuplicateField { .. } => "duplicate-field", "Duplicate field";
    E0110 Resolution DuplicateVariant { .. } => "duplicate-variant", "Duplicate variant";
    E0111 Resolution DuplicateMethod { .. } => "duplicate-method", "Duplicate method";
    E0112 Resolution AmbiguousMethod { .. } => "ambiguous-method", "Multiple methods match this call";
    E0113 Resolution UnknownType { .. } => "unknown-type", "Unknown type";
    E0114 Resolution UnknownTrait { .. } => "unknown-trait", "Unknown trait";

    E0202 Type InvalidNumericCast { .. } => "invalid-numeric-cast", "Invalid numeric cast";
    E0203 Type InvalidCallTarget { .. } => "invalid-call-target", "Invalid call target";
    E0204 Type ArgumentTypeMismatch { .. } => "argument-type-mismatch", "Argument has the wrong type";
    E0205 Type InvalidValueTarget { .. } => "invalid-value-target", "Expected a value";
    E0206 Type InvalidTraitReference { .. } => "invalid-trait-reference", "Invalid trait reference";
    E0207 Type InvalidTypeAlias { .. } => "invalid-type-alias", "Invalid type alias";
    E0208 Type InvalidAssociatedType { .. } => "invalid-associated-type", "Invalid associated type";
    E0209 Type InvalidAssociatedConst { .. } => "invalid-associated-const", "Invalid associated const";
    E0210 Type InvalidIndexTarget { .. } => "invalid-index-target", "Invalid index target";
    E0211 Type UnknownConstType { .. } => "unknown-const-type", "Unknown const type";
    E0212 Type InvalidConstInitializer { .. } => "invalid-const-initializer", "Invalid const initializer";
    E0213 Type InvalidLiteral { .. } => "invalid-literal", "Invalid literal";
    E0214 Type ConstCycle { .. } => "const-cycle", "Constant depends on itself";
    E0215 Type CallArityMismatch { .. } => "call-arity-mismatch", "Wrong number of arguments";
    E0216 Type StandardConstraintNotSatisfied { .. } => "standard-constraint-not-satisfied", "Required standard constraint is not satisfied";
    E0217 Type InvalidAssignmentTarget { .. } => "invalid-assignment-target", "Cannot assign to this target";
    E0218 Type AssignmentTypeMismatch { .. } => "assignment-type-mismatch", "Assignment type mismatch";
    E0219 Type BinaryOperandTypeMismatch { .. } => "binary-operand-type-mismatch", "Binary operand type mismatch";
    E0220 Type UnaryOperandTypeMismatch { .. } => "unary-operand-type-mismatch", "Unary operand type mismatch";
    E0221 Type ArrayElementTypeMismatch { .. } => "array-element-type-mismatch", "Array elements have incompatible types";
    E0222 Type InvalidStructInitializer { .. } => "invalid-struct-initializer", "Invalid struct initializer";
    E0223 Type InvalidBoundTarget { .. } => "invalid-bound-target", "Invalid bound target";
    E0224 Type CannotInferGenericArgument { .. } => "cannot-infer-generic-argument", "Cannot infer a generic argument";
    E0225 Type GenericBoundNotSatisfied { .. } => "generic-bound-not-satisfied", "Generic bound is not satisfied";
    E0226 Type InvalidTraitImpl { .. } => "invalid-trait-impl", "Invalid trait impl";
    E0227 Type InvalidInterfaceType { .. } => "invalid-interface-type", "Invalid interface type";
    E0228 Type TraitMethodMismatch { .. } => "trait-method-mismatch", "Method does not match its trait declaration";
    E0229 Type ReturnTypeMismatch { .. } => "return-type-mismatch", "Return value has the wrong type";
    E0230 Type InvalidValueStruct { .. } => "invalid-value-struct", "Invalid value struct declaration";

    E0301 ControlFlow NonExhaustiveEnumMatch { .. } => "non-exhaustive-enum-match", "Match does not cover every variant";
    E0302 ControlFlow AwaitOutsideAsync => "await-outside-async", "Await requires an async context";
    E0303 ControlFlow InvalidAwaitOperand { .. } => "invalid-await-operand", "Invalid await operand";
    E0304 ControlFlow InvalidForIterable { .. } => "invalid-for-iterable", "Invalid for iterable";
    E0305 ControlFlow BreakValueOutsideLoopExpression => "break-value-outside-loop-expression", "Only a loop expression can return a break value";
    E0306 ControlFlow BreakValueTypeMismatch { .. } => "break-value-type-mismatch", "Break value type mismatch";
    E0307 ControlFlow PatternTypeMismatch { .. } => "pattern-type-mismatch", "Pattern type mismatch";
    E0308 ControlFlow ConditionTypeMismatch { .. } => "condition-type-mismatch", "Condition type mismatch";
    E0309 ControlFlow IfBranchTypeMismatch { .. } => "if-branch-type-mismatch", "Branches of if have incompatible types";
    E0310 ControlFlow MatchArmTypeMismatch { .. } => "match-arm-type-mismatch", "Match arms have incompatible types";
    E0311 ControlFlow BindingElseMustDiverge => "binding-else-must-diverge", "The else branch of a conditional binding must diverge";
    E0312 ControlFlow BreakOutsideLoop => "break-outside-loop", "Break outside loop";
    E0313 ControlFlow ContinueOutsideLoop => "continue-outside-loop", "Continue outside loop";

    E0401 Interop GenericHostType { .. } => "generic-host-type", "Host structs cannot have type parameters";
    E0402 Interop InvalidNativeSignature { .. } => "invalid-native-signature", "Invalid Native signature";
    E0405 Interop CompoundAssignmentToHostField => "compound-assignment-to-host-field", "Compound assignment to a Host field";
    E0406 Interop InvalidHostStorage { .. } => "invalid-host-storage", "Host handle in Script storage";
    E0407 Interop UnavailableHostDeclarations { .. } => "unavailable-host-declarations", "Host declarations are unavailable";

    E0501 Lowering InvalidLanguageRole { .. } => "invalid-language-role", "Invalid language role";
    E0502 Lowering UnresolvedConcreteType { .. } => "unresolved-concrete-type", "Lowering needs a concrete type";
    E0503 Lowering CompileLimitExceeded { .. } => "compile-limit-exceeded", "Compiler limit exceeded";
}

#[cfg(test)]
mod tests;
