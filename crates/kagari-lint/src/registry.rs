//! The finite first-release rule registry; no dynamic passes or rule groups.

use crate::policy::Level;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LintId {
    UnusedBinding,
    UnusedParameter,
    UnnecessaryVar,
    NonSnakeCase,
    NonUpperCamelCase,
    NonUpperCaseGlobals,
    DerivedHashWithManualEq,
    SuspiciousPattern,
    UnfulfilledLintExpectations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Syntax,
    Semantic,
}

pub struct Rule {
    pub id: LintId,
    pub name: &'static str,
    pub stage: Stage,
    pub default_level: Level,
    pub rationale: &'static str,
    pub scope: &'static str,
    pub example: &'static str,
    pub limitation: &'static str,
}

pub const RULES: [Rule; 9] = [
    Rule {
        default_level: Level::Warn,
        id: LintId::UnusedBinding,
        name: "unused_binding",
        stage: Stage::Semantic,
        rationale: "A local binding has no resolved reads.",
        scope: "Local and pattern bindings, including shadowing and closure reads; underscore names express intent.",
        example: "Warn: val unused = record_event(); Pass: val _unused = record_event();",
        limitation: "Prefix an intentionally unread name with `_`. Keep initializers and writes that may have side effects.",
    },
    Rule {
        default_level: Level::Warn,
        id: LintId::UnusedParameter,
        name: "unused_parameter",
        stage: Stage::Semantic,
        rationale: "A source-body parameter has no resolved reads.",
        scope: "Function and closure parameters; excludes bodyless signatures, self and underscore names.",
        example: "Warn: fn f(value:i32) {} Pass: fn f(_value:i32) {}",
        limitation: "Prefix an intentionally unused parameter with `_` to keep its position. This check skips invalid bodies.",
    },
    Rule {
        default_level: Level::Warn,
        id: LintId::UnnecessaryVar,
        name: "unnecessary_var",
        stage: Stage::Semantic,
        rationale: "An initialized local variable is never rebound and can use val.",
        scope: "Ordinary local var bindings; direct and compound assignments count as rebinding, member mutation does not.",
        example: "Warn: var count=1; consume(count); Pass: var count=1; count+=1;",
        limitation: "Updating a field leaves the binding intact. This check skips captures and deferred initialization.",
    },
    Rule {
        default_level: Level::Warn,
        id: LintId::NonSnakeCase,
        name: "non_snake_case",
        stage: Stage::Semantic,
        rationale: "Value/member names use snake_case.",
        scope: "Functions, methods, modules, fields, locals and parameters; trait implementation methods follow their declaration.",
        example: "Warn: fn BadName() {} Pass: fn good_name() {}",
        limitation: "Uses Unicode case predicates without normalization; current source identifiers are ASCII. Leading underscores are permitted. Invalid shared contracts suppress semantic naming checks.",
    },
    Rule {
        default_level: Level::Warn,
        id: LintId::NonUpperCamelCase,
        name: "non_upper_camel_case",
        stage: Stage::Syntax,
        rationale: "Type-like names use UpperCamelCase.",
        scope: "Named types, traits, generic type parameters and enum variants. Acronyms such as HTTPServer are accepted.",
        example: "Warn: struct bad_name {} Pass: struct GoodName {}",
        limitation: "Leading underscores are permitted, internal underscores are discouraged. No identifier normalization or ASCII conversion is suggested.",
    },
    Rule {
        default_level: Level::Warn,
        id: LintId::NonUpperCaseGlobals,
        name: "non_upper_case_globals",
        stage: Stage::Syntax,
        rationale: "Declared constants and module statics use UPPER_CASE.",
        scope: "Const and module static declarations; ordinary val and var bindings are excluded.",
        example: "Warn: const limit:i32=1; Pass: const LIMIT:i32=1;",
        limitation: "Uses Unicode case predicates without changing source spelling or resolution.",
    },
    Rule {
        default_level: Level::Warn,
        id: LintId::DerivedHashWithManualEq,
        name: "derived_hash_with_manual_eq",
        stage: Stage::Semantic,
        rationale: "A derived Hash can include fields that handwritten PartialEq ignores, giving equal keys different hashes.",
        scope: "Derived Hash requests with an overlapping handwritten PartialEq in the same package.",
        example: "Warn: #[derive(Hash)] struct Key {} with a manual PartialEq. Pass: #[derive(PartialEq, Hash)] struct Key {}",
        limitation: "Receiver overlap does not prove a violation. Derive both traits or implement both consistently.",
    },
    Rule {
        default_level: Level::Warn,
        id: LintId::SuspiciousPattern,
        name: "suspicious_pattern",
        stage: Stage::Semantic,
        rationale: "A pattern can always match, bind instead of comparing, or select a constructor instead of binding.",
        scope: "Irrefutable `if val` and `while val` conditions, field shorthand selecting a constructor, and bare match arms hiding a constant. A bare binding never compares a constant.",
        example: "With `struct Token;`, `Box { Token }` binds nothing. Use `Box { Token: saved }` to bind the field or `Box { Token: self::Token }` to match explicitly.",
        limitation: "Choose whether to bind, discard or test the value explicitly. No automatic rewrite is suggested.",
    },
    Rule {
        default_level: Level::Warn,
        id: LintId::UnfulfilledLintExpectations,
        name: "unfulfilled_lint_expectations",
        stage: Stage::Semantic,
        rationale: "An expected lint did not occur in its scope.",
        scope: "One expectation per rule on a checked declaration or module.",
        example: "Warn: #[expect(unused_parameter)] fn f() {}",
        limitation: "Remove stale expectations. Skipped checks cannot disprove an expectation.",
    },
];

impl LintId {
    pub fn rule(self) -> &'static Rule {
        RULES
            .iter()
            .find(|rule| rule.id == self)
            .expect("finite lint registry")
    }

    pub fn parse(name: &str) -> Option<Self> {
        RULES
            .iter()
            .find(|rule| rule.name == name)
            .map(|rule| rule.id)
    }
}
