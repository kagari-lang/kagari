//! Attached attributes use the shared declaration/value grammar, with bounded nesting.

use kagari_source::diagnostic::DiagnosticKind;

use crate::{
    ast::{
        item::{
            Attribute, AttributeArg, AttributeArgs, AttributeKey, AttributeList, AttributePayload,
            AttributeValue, Attributes,
        },
        site::Required,
    },
    parser::core::{Built, Parser},
    token::TokenKind,
};

pub(super) enum AttributedItemKind {
    Keyword(TokenKind),
    ModifiedStruct { modifier_index: usize },
    UnrecognizedPrefixedItem,
}

impl Parser<'_> {
    pub(super) fn attributed_item_kind(&self) -> Option<TokenKind> {
        match self.attributed_item_head()? {
            AttributedItemKind::Keyword(kind) => Some(kind),
            _ => None,
        }
    }

    pub(super) fn attributed_item_head(&self) -> Option<AttributedItemKind> {
        let mut cursor = self.cursor();
        let mut kind = self.nth_nontrivia_kind_from(&mut cursor)?;
        'attributes: while kind == TokenKind::Hash {
            if self.nth_nontrivia_kind_from(&mut cursor)? != TokenKind::LBracket {
                return None;
            }
            kind = self.nth_nontrivia_kind_from(&mut cursor)?;
            if !matches!(
                kind,
                TokenKind::Ident | TokenKind::CrateKw | TokenKind::SelfKw | TokenKind::SuperKw
            ) {
                return None;
            }
            kind = self.nth_nontrivia_kind_from(&mut cursor)?;
            while kind == TokenKind::ColonColon {
                kind = self.nth_nontrivia_kind_from(&mut cursor)?;
                if !matches!(
                    kind,
                    TokenKind::Ident | TokenKind::CrateKw | TokenKind::SelfKw | TokenKind::SuperKw
                ) {
                    return None;
                }
                kind = self.nth_nontrivia_kind_from(&mut cursor)?;
            }
            if kind == TokenKind::Eq {
                // A list value owns its brackets inside the outer attribute.
                let mut depth = 1usize;
                while depth > 0 {
                    kind = self.nth_nontrivia_kind_from(&mut cursor)?;
                    match kind {
                        // An attribute value cannot contain another outer attribute.
                        // Let parse_attributes recover its missing close before '#'.
                        TokenKind::Hash => continue 'attributes,
                        TokenKind::LBracket => depth += 1,
                        TokenKind::RBracket => depth -= 1,
                        TokenKind::ColonColon => {}
                        // List separator recovery consumes unknown tokens.
                        TokenKind::Comma | TokenKind::Eq | TokenKind::Unknown if depth > 1 => {}
                        _ if attribute_value_start(&kind) => {}
                        // Do not take a later declaration's modifier as our own.
                        _ => return None,
                    }
                }
            } else if kind == TokenKind::LParen {
                let mut depth = 1usize;
                while depth > 0 {
                    kind = self.nth_nontrivia_kind_from(&mut cursor)?;
                    match kind {
                        TokenKind::LParen => depth += 1,
                        TokenKind::RParen => depth -= 1,
                        TokenKind::Eof => return None,
                        _ => {}
                    }
                }
                kind = self.nth_nontrivia_kind_from(&mut cursor)?;
            }
            if kind != TokenKind::RBracket {
                return None;
            }
            kind = self.nth_nontrivia_kind_from(&mut cursor)?;
        }
        if kind == TokenKind::PubKw {
            let next = self.nth_nontrivia_kind_from(&mut cursor)?;
            if next == TokenKind::LParen {
                self.nth_nontrivia_kind_from(&mut cursor)?;
                self.nth_nontrivia_kind_from(&mut cursor)?;
                kind = self.nth_nontrivia_kind_from(&mut cursor)?;
            } else {
                kind = next;
            }
        }
        let modifier_index = cursor - 1;
        Some(match kind {
            TokenKind::NativeKw => match self.nth_nontrivia_kind_from(&mut cursor)? {
                kind @ (TokenKind::FnKw | TokenKind::AsyncKw) => AttributedItemKind::Keyword(kind),
                TokenKind::StructKw => AttributedItemKind::ModifiedStruct { modifier_index },
                _ => AttributedItemKind::UnrecognizedPrefixedItem,
            },
            TokenKind::Ident if self.token_text(modifier_index) == "host" => {
                if self.nth_nontrivia_kind_from(&mut cursor) == Some(TokenKind::StructKw) {
                    AttributedItemKind::ModifiedStruct { modifier_index }
                } else {
                    AttributedItemKind::UnrecognizedPrefixedItem
                }
            }
            _ => AttributedItemKind::Keyword(kind),
        })
    }

    pub(crate) fn parse_attributes(&mut self) -> Attributes {
        let mut attributes = Vec::new();
        while self.at(TokenKind::Hash) && self.continue_parsing() {
            let mark = self.begin();
            let hash = self.take();
            let open = self.expect(TokenKind::LBracket, DiagnosticKind::UnexpectedToken);
            let path = self.parse_path();
            let payload = if let Some(equal) = self.eat(TokenKind::Eq) {
                Some(AttributePayload::Value {
                    equal,
                    value: self.parse_attribute_value().node,
                })
            } else if self.at(TokenKind::LParen) {
                let args_mark = self.begin();
                let open = self.take();
                let (arguments, _) = self.list(
                    TokenKind::RParen,
                    Self::attribute_value_starts,
                    Self::parse_attribute_arg,
                    1,
                    0,
                );
                let close = self.expect(TokenKind::RParen, DiagnosticKind::ExpectedClosingParen);
                let site = self.end(args_mark);
                Some(AttributePayload::Arguments(AttributeArgs {
                    site,
                    open,
                    arguments,
                    close,
                }))
            } else {
                None
            };
            let close = self.expect(TokenKind::RBracket, DiagnosticKind::UnexpectedToken);
            let site = self.end(mark);
            attributes.push(Attribute {
                site,
                hash,
                open,
                path,
                payload,
                close,
            });
        }
        Attributes::new(attributes)
    }

    fn attribute_value_starts(&self) -> bool {
        attribute_value_start(&self.current_kind())
    }

    fn parse_attribute_arg(&mut self) -> Built<AttributeArg> {
        let mark = self.begin();
        let key = if self.at(TokenKind::Ident) && self.nth_nontrivia_kind(1) == Some(TokenKind::Eq)
        {
            let Required::Present(name) = self.parse_name(DiagnosticKind::ExpectedFunctionName)
            else {
                unreachable!("looked-ahead name")
            };
            Some(AttributeKey {
                name,
                equal: self.take(),
            })
        } else {
            None
        };
        let value = self.parse_attribute_value();
        let site = self.end(mark);
        Built::present(
            AttributeArg {
                site,
                key,
                value: value.node,
            },
            self.completed_depth,
        )
    }

    fn parse_attribute_value(&mut self) -> Built<AttributeValue> {
        self.with_nesting(Self::parse_attribute_value_inner)
            .unwrap_or_else(|| Built::missing(self.anchor()))
    }

    fn parse_attribute_value_inner(&mut self) -> Built<AttributeValue> {
        match self.current_kind() {
            TokenKind::Number
            | TokenKind::Float
            | TokenKind::String
            | TokenKind::Char
            | TokenKind::ByteChar
            | TokenKind::TrueKw
            | TokenKind::FalseKw => {
                let mark = self.begin();
                let literal = self.parse_literal();
                self.end(mark);
                Built::present(AttributeValue::Literal(literal), self.completed_depth)
            }
            TokenKind::LBracket => {
                let mark = self.begin();
                let open = self.take();
                let (elements, _) = self.list(
                    TokenKind::RBracket,
                    Self::attribute_value_starts,
                    Self::parse_attribute_arg,
                    1,
                    0,
                );
                let close =
                    self.expect(TokenKind::RBracket, DiagnosticKind::ExpectedClosingBracket);
                let site = self.end(mark);
                Built::present(
                    AttributeValue::List(AttributeList {
                        site,
                        open,
                        elements,
                        close,
                    }),
                    self.completed_depth,
                )
            }
            _ if self.path_starts() => {
                let mark = self.begin();
                let path = self.parse_path();
                self.end(mark);
                Built {
                    node: match path {
                        Required::Present(path) => Required::Present(AttributeValue::Path(path)),
                        Required::Missing { at } => Required::Missing { at },
                    },
                    depth: self.completed_depth,
                }
            }
            _ => {
                self.error_here(DiagnosticKind::ExpectedExpression);
                Built::missing(self.anchor())
            }
        }
    }
}

fn attribute_value_start(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident
            | TokenKind::CrateKw
            | TokenKind::SelfKw
            | TokenKind::SuperKw
            | TokenKind::Number
            | TokenKind::Float
            | TokenKind::String
            | TokenKind::Char
            | TokenKind::ByteChar
            | TokenKind::TrueKw
            | TokenKind::FalseKw
            | TokenKind::LBracket
    )
}
