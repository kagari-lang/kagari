//! Encode header attributes in authored order, remapping their local targets.

use kagari_syntax::{lexer::lex, token::TokenKind};
use rustc_hash::FxHashMap;

use crate::hir::{
    attribute::{
        AttributeArgument, AttributeFact, AttributeForm, AttributePayload, AttributeTarget,
        AttributeValue,
    },
    ids::FunctionId,
    item::Item,
};

use super::HeaderEncoder;

#[derive(Default)]
pub(super) struct AttributeTargets {
    ordinals: FxHashMap<AttributeTarget, Option<usize>>,
    next: usize,
}

impl AttributeTargets {
    pub(super) fn new(attributes: &[AttributeFact]) -> Self {
        Self {
            ordinals: attributes.iter().map(|fact| (fact.target, None)).collect(),
            next: 0,
        }
    }

    pub(super) fn visit(&mut self, target: AttributeTarget) {
        if let Some(ordinal) = self.ordinals.get_mut(&target) {
            *ordinal = Some(self.next);
        }
        self.next += 1;
    }

    fn ordinal(&self, target: AttributeTarget) -> Option<usize> {
        self.ordinals.get(&target).copied().flatten()
    }
}

impl HeaderEncoder<'_> {
    pub(super) fn attributes(&mut self, attributes: &[AttributeFact]) {
        // Use the map only for lookup. The stream contains ordinals in the header
        // walk, independent of arena IDs and body-local declarations.
        let included = attributes
            .iter()
            .filter(|fact| self.attributes.ordinal(fact.target).is_some())
            .count();
        self.number(included);
        for fact in attributes {
            if let Some(ordinal) = self.attributes.ordinal(fact.target) {
                self.number(ordinal);
                self.text(&fact.name);
                self.attribute_form(&fact.form);
            }
        }
    }

    pub(super) fn local_function_attributes(&mut self, id: FunctionId) {
        let target = AttributeTarget::Item(Item::Function(id));
        for fact in &self.module.headers.attributes {
            if fact.target == target {
                self.tag(1);
                self.text(&fact.name);
                self.attribute_form(&fact.form);
            }
        }
        self.tag(0);
    }

    fn attribute_form(&mut self, form: &AttributeForm) {
        match form {
            AttributeForm::Bare => self.tag(0),
            AttributeForm::Value(value) => {
                self.tag(1);
                self.attribute_value(value);
            }
            AttributeForm::Arguments(arguments) => {
                self.tag(2);
                self.attribute_arguments(arguments);
            }
            AttributeForm::Malformed { recovered } => {
                self.tag(3);
                self.optional(recovered.as_ref(), Self::attribute_payload);
            }
        }
    }

    fn attribute_payload(&mut self, payload: &AttributePayload) {
        match payload {
            AttributePayload::Bare => self.tag(0),
            AttributePayload::Value(value) => {
                self.tag(1);
                self.attribute_value(value);
            }
            AttributePayload::Arguments(arguments) => {
                self.tag(2);
                self.attribute_arguments(arguments);
            }
        }
    }

    fn attribute_arguments(&mut self, arguments: &[AttributeArgument]) {
        self.sequence(arguments.iter(), |e, argument| {
            e.optional(argument.name.as_deref(), Self::text);
            e.attribute_value(&argument.value);
        });
    }

    fn attribute_value(&mut self, value: &AttributeValue) {
        match value {
            AttributeValue::Literal(text) => {
                self.tag(0);
                self.text(text);
            }
            AttributeValue::Path(text) => {
                self.tag(1);
                // HIR preserves raw path spelling for tooling, including comments
                // between segments. Only the written tokens belong to the digest.
                let tokens = lex(text);
                let written = tokens
                    .iter()
                    .filter(|token| !token.kind.is_trivia() && token.kind != TokenKind::Eof);
                self.number(written.clone().count());
                for token in written {
                    self.text(&text[token.span.start..token.span.end]);
                }
            }
            AttributeValue::List(arguments) => {
                self.tag(2);
                self.attribute_arguments(arguments);
            }
            AttributeValue::Missing => self.tag(3),
            AttributeValue::Malformed => self.tag(4),
        }
    }
}
