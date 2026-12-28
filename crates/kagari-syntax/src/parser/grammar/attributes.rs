//! Attached attributes use the shared declaration/value grammar, with bounded nesting.

use super::signature::PathContext;
use kagari_source::diagnostic::DiagnosticKind;

use crate::{
    ast::{
        item::{
            Attribute, AttributeArg, AttributeArgs, AttributeKey, AttributeList, AttributePayload,
            AttributeValue, Attributes,
        },
        misc::Path,
        selection::{Control, control},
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Item,
    Function,
    Nested,
}

#[derive(Default)]
struct Controls {
    marker: bool,
    condition: bool,
}

impl Controls {
    fn check(
        &mut self,
        parser: &Parser<'_>,
        target: Target,
        attribute: &Attribute,
    ) -> Option<&'static str> {
        let Path::Single(name) = attribute.path.as_ref()? else {
            return None;
        };
        match control(parser.token_text(name.token.index() as usize))? {
            Control::Marker => {
                if target != Target::Function {
                    return Some("#[test] requires a module-level function");
                }
                if self.marker {
                    return Some("duplicate #[test]");
                }
                self.marker = true;
                attribute
                    .payload
                    .is_some()
                    .then_some("expected bare #[test]")
            }
            Control::Condition => {
                if target == Target::Nested {
                    return Some("#[cfg(test)] requires a module-level item");
                }
                if self.condition {
                    return Some("duplicate #[cfg(test)]");
                }
                self.condition = true;
                // Inspect the original list so a missing argument cannot be
                // filtered out and turn a damaged predicate into a valid one.
                if let Some(AttributePayload::Arguments(args)) = &attribute.payload
                    && let [entry] = args.arguments.entries.as_ref()
                    && let Required::Present(arg) = &entry.element
                    && arg.key.is_none()
                    && let Required::Present(AttributeValue::Path(Path::Single(name))) = &arg.value
                    && parser.token_text(name.token.index() as usize) == "test"
                {
                    return None;
                }
                Some("expected #[cfg(test)]")
            }
        }
    }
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
            if !path_segment(&self.nth_nontrivia_kind_from(&mut cursor)?) {
                return None;
            }
            kind = self.after_attribute_segment(&mut cursor)?;
            if kind == TokenKind::Eq {
                // Consume exactly one value. A missing outer close leaves the
                // next attribute or declaration at the parser's recovery point.
                kind = self.nth_nontrivia_kind_from(&mut cursor)?;
                if kind == TokenKind::LBracket {
                    let mut depth = 1usize;
                    while depth > 0 {
                        kind = self.nth_nontrivia_kind_from(&mut cursor)?;
                        match kind {
                            TokenKind::LBracket => depth += 1,
                            TokenKind::RBracket => depth -= 1,
                            TokenKind::ColonColon
                            | TokenKind::Comma
                            | TokenKind::Eq
                            | TokenKind::Unknown => {}
                            _ if attribute_value_start(&kind) => {}
                            _ => continue 'attributes,
                        }
                    }
                    kind = self.nth_nontrivia_kind_from(&mut cursor)?;
                } else if path_segment(&kind) {
                    kind = self.after_attribute_segment(&mut cursor)?;
                } else if attribute_value_start(&kind) {
                    kind = self.nth_nontrivia_kind_from(&mut cursor)?;
                }
                if kind != TokenKind::RBracket {
                    continue 'attributes;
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
            TokenKind::Ident if matches!(self.token_text(modifier_index), "host" | "value") => {
                if self.nth_nontrivia_kind_from(&mut cursor) == Some(TokenKind::StructKw) {
                    AttributedItemKind::ModifiedStruct { modifier_index }
                } else {
                    AttributedItemKind::UnrecognizedPrefixedItem
                }
            }
            _ => AttributedItemKind::Keyword(kind),
        })
    }

    fn after_attribute_segment(&self, cursor: &mut usize) -> Option<TokenKind> {
        let mut kind = self.nth_nontrivia_kind_from(cursor)?;
        while kind == TokenKind::ColonColon {
            kind = self.nth_nontrivia_kind_from(cursor)?;
            if kind == TokenKind::RBracket {
                break;
            }
            if !path_segment(&kind) {
                return None;
            }
            kind = self.nth_nontrivia_kind_from(cursor)?;
        }
        Some(kind)
    }

    pub(super) fn parse_attributes(&mut self, target: Target) -> Attributes {
        let mut attributes = Vec::new();
        let mut controls = Controls::default();
        while self.at(TokenKind::Hash) && self.continue_parsing() {
            let mark = self.begin();
            let hash = self.take();
            let open = self.expect(TokenKind::LBracket, DiagnosticKind::UnexpectedToken);
            let path = self.parse_path(PathContext::Prefix);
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
            // Prefix paths leave an incomplete separator unconsumed. Keep
            // it on the attribute so the next attribute stays on this item.
            if self.at(TokenKind::ColonColon)
                && self.nth_nontrivia_kind(1) == Some(TokenKind::RBracket)
            {
                self.position(4, 0); // Attribute.close
                self.error_here(DiagnosticKind::ExpectedPath);
                self.bump_as_error();
            }
            let close = self.expect(TokenKind::RBracket, DiagnosticKind::UnexpectedToken);
            let site = self.end(mark);
            let attribute = Attribute {
                site,
                hash,
                open,
                path,
                payload,
                close,
            };
            if let Some(reason) = controls.check(self, target, &attribute) {
                self.error_at(
                    hash.index() as usize,
                    DiagnosticKind::InvalidTestDeclaration { reason },
                );
            }
            attributes.push(attribute);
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
                let path = self.parse_started_path(PathContext::Prefix);
                self.end(mark);
                Built::present(AttributeValue::Path(path), self.completed_depth)
            }
            _ => {
                self.error_here(DiagnosticKind::ExpectedExpression);
                Built::missing(self.anchor())
            }
        }
    }
}

fn path_segment(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident | TokenKind::CrateKw | TokenKind::SelfKw | TokenKind::SuperKw
    )
}

fn attribute_value_start(kind: &TokenKind) -> bool {
    path_segment(kind)
        || matches!(
            kind,
            TokenKind::Number
                | TokenKind::Float
                | TokenKind::String
                | TokenKind::Char
                | TokenKind::ByteChar
                | TokenKind::TrueKw
                | TokenKind::FalseKw
                | TokenKind::LBracket
        )
}
