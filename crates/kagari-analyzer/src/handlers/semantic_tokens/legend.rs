use super::Mode;
use kagari_analyzer::ide::semantic_tokens::{Kind, Modifier, Style};
use lsp_types::{
    InitializeParams, SemanticTokenModifier, SemanticTokenType, SemanticTokensFullOptions,
    SemanticTokensLegend, SemanticTokensOptions, TokenFormat,
};
use std::collections::BTreeMap;

pub(super) struct Legend {
    options: SemanticTokensOptions,
    types: BTreeMap<Kind, u32>,
    modifiers: Vec<Modifier>,
}

impl Legend {
    pub(super) fn negotiate(params: &InitializeParams) -> Option<Self> {
        let client = params
            .capabilities
            .text_document
            .as_ref()?
            .semantic_tokens
            .as_ref()?;
        if !client.formats.contains(&TokenFormat::RELATIVE) {
            return None;
        }
        let range = client.requests.range.filter(|range| *range);
        let full = match client.requests.full {
            Some(SemanticTokensFullOptions::Bool(true)) => {
                Some(SemanticTokensFullOptions::Bool(true))
            }
            Some(SemanticTokensFullOptions::Delta { delta: Some(true) }) => {
                Some(SemanticTokensFullOptions::Delta { delta: Some(true) })
            }
            Some(SemanticTokensFullOptions::Delta { .. }) => {
                Some(SemanticTokensFullOptions::Bool(true))
            }
            _ => None,
        };
        if range.is_none() && full.is_none() {
            return None;
        }

        let mut legend = SemanticTokensLegend::default();
        let mut types = BTreeMap::new();
        for (kind, preferred) in TYPES {
            let Some(name) = preferred
                .iter()
                .map(|name| SemanticTokenType::new(name))
                .find(|name| client.token_types.contains(name))
            else {
                continue;
            };
            let index = legend
                .token_types
                .iter()
                .position(|entry| entry == &name)
                .unwrap_or_else(|| {
                    let index = legend.token_types.len();
                    legend.token_types.push(name);
                    index
                });
            types.insert(*kind, index as u32);
        }
        if types.is_empty() {
            return None;
        }
        let mut modifiers = Vec::new();
        for (modifier, name) in MODIFIERS {
            let name = SemanticTokenModifier::new(name);
            if client.token_modifiers.contains(&name) {
                modifiers.push(*modifier);
                legend.token_modifiers.push(name);
            }
        }
        Some(Self {
            options: SemanticTokensOptions {
                legend,
                range,
                full,
                ..Default::default()
            },
            types,
            modifiers,
        })
    }

    pub(super) fn options(&self) -> SemanticTokensOptions {
        self.options.clone()
    }

    pub(super) fn delta(&self) -> bool {
        matches!(
            self.options.full,
            Some(SemanticTokensFullOptions::Delta { delta: Some(true) })
        )
    }

    pub(super) fn accepts(&self, request: &Mode) -> bool {
        match request {
            Mode::Full => self.options.full.is_some(),
            Mode::Delta(_) => self.delta(),
            Mode::Range(_) => self.options.range == Some(true),
        }
    }

    pub(super) fn encode(&self, style: Style) -> Option<(u32, u32)> {
        let kind = *self.types.get(&style.kind)?;
        let mut bits = 0;
        for (index, &modifier) in self.modifiers.iter().enumerate() {
            if style.has(modifier) {
                bits |= 1 << index;
            }
        }
        Some((kind, bits))
    }
}

const TYPES: &[(Kind, &[&str])] = &[
    (Kind::Namespace, &["namespace"]),
    (Kind::Type, &["type"]),
    (Kind::Struct, &["struct", "class", "type"]),
    (Kind::Enum, &["enum", "type"]),
    (Kind::EnumMember, &["enumMember", "property"]),
    (Kind::Trait, &["trait", "interface", "type"]),
    (Kind::TypeParameter, &["typeParameter", "type"]),
    (Kind::Function, &["function"]),
    (Kind::Method, &["method", "function"]),
    (Kind::Parameter, &["parameter", "variable"]),
    (Kind::Variable, &["variable"]),
    (Kind::Property, &["property", "variable"]),
    (Kind::Keyword, &["keyword"]),
    (Kind::Operator, &["operator"]),
    (Kind::String, &["string"]),
    (Kind::Number, &["number"]),
    (Kind::Comment, &["comment"]),
];

const MODIFIERS: &[(Modifier, &str)] = &[
    (Modifier::Declaration, "declaration"),
    (Modifier::Definition, "definition"),
    (Modifier::Readonly, "readonly"),
    (Modifier::Static, "static"),
    (Modifier::Async, "async"),
    (Modifier::Host, "host"),
    (Modifier::Native, "native"),
    (Modifier::DefaultLibrary, "defaultLibrary"),
    (Modifier::Modification, "modification"),
    (Modifier::Mutable, "mutable"),
];
