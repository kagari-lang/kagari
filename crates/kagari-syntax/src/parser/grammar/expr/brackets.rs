//! A bracketed literal parses its first expression once, then dispatches on punctuation.

use kagari_source::diagnostic::DiagnosticKind;

use crate::{
    ast::{
        expr::{
            ArrayContents, ArrayExpr, CollectionContents, CollectionEntry, CollectionExpr, Expr,
            PathExpr,
        },
        site::{ListEntry, Required},
        tokens::{LBracket, RBracket, Token},
    },
    parser::core::{Built, Parser},
    token::TokenKind,
};

impl Parser<'_> {
    pub(super) fn parse_array(&mut self) -> Built<Expr> {
        let mark = self.begin();
        let open = self.take();
        let first = (!self.at(TokenKind::RBracket)).then(|| self.parse_expr());
        let contents = self.parse_items(first, 1, Self::parse_expr);
        let close = self.expect(TokenKind::RBracket, DiagnosticKind::ExpectedClosingBracket);
        let site = self.end(mark);
        Built::present(
            Expr::ArrayExpr(Box::new(ArrayExpr {
                site,
                open,
                contents,
                close,
            })),
            self.completed_depth,
        )
    }

    pub(super) fn parse_collection(&mut self, path: Built<PathExpr>) -> Built<Expr> {
        let mark = self.begin_at(self.first(&path, self.cursor()), path.depth);
        let separator = self.take();
        let (open, contents, close) = self.parse_collection_brackets();
        let site = self.end(mark);
        Built::present(
            Expr::CollectionExpr(Box::new(CollectionExpr {
                site,
                path: path.node,
                separator,
                open,
                contents,
                close,
            })),
            self.completed_depth,
        )
    }

    pub(in crate::parser::grammar) fn reject_collection_brackets(&mut self) {
        self.rejected(|parser| {
            let mark = parser.begin();
            parser.with_struct_literals(true, Self::parse_collection_brackets);
            parser.end(mark);
        });
    }

    fn parse_collection_brackets(
        &mut self,
    ) -> (
        Token<LBracket>,
        CollectionContents,
        Required<Token<RBracket>>,
    ) {
        let open = self.take();
        let mut first = (!self.at(TokenKind::RBracket)).then(|| self.parse_expr());
        let contents = if self.at(TokenKind::Colon) {
            let (entries, _) = self.list(
                TokenKind::RBracket,
                Self::expr_starts,
                |parser| {
                    let key = first.take().unwrap_or_else(|| parser.parse_expr());
                    let entry = parser.parse_collection_entry(key);
                    parser.reject_extra_operands(false);
                    entry
                },
                CollectionExpr::CONTENTS_FIELD,
                0,
            );
            CollectionContents::Entries(entries)
        } else {
            let items = self.parse_items(first, CollectionExpr::CONTENTS_FIELD, |parser| {
                let item = parser.parse_expr();
                parser.reject_extra_operands(false);
                item
            });
            if matches!(items, ArrayContents::Repeat { .. }) {
                self.position(CollectionExpr::CLOSE_FIELD, 0);
                self.reject_extra_operands(true);
            }
            CollectionContents::Items(items)
        };
        let close = self.expect(TokenKind::RBracket, DiagnosticKind::ExpectedClosingBracket);
        (open, contents, close)
    }

    fn parse_collection_entry(&mut self, key: Built<Expr>) -> Built<CollectionEntry> {
        let mark = self.begin_at(self.first(&key, self.cursor()), key.depth);
        let colon = self.expect(TokenKind::Colon, DiagnosticKind::UnexpectedToken);
        let value = if colon.as_ref().is_some() || self.expr_starts() {
            self.parse_expr().node
        } else {
            Required::Missing { at: self.anchor() }
        };
        let site = self.end(mark);
        Built::present(
            CollectionEntry {
                site,
                key: key.node,
                colon,
                value,
            },
            self.completed_depth,
        )
    }

    // Parse rejected expressions to skip nested delimiters. Commas still start a
    // new sibling in a list, but are always errors after a repeat count.
    fn reject_extra_operands(&mut self, repeat: bool) {
        while (matches!(self.current_kind(), TokenKind::Colon | TokenKind::Semi)
            || repeat && self.at(TokenKind::Comma))
            && self.continue_parsing()
        {
            if !repeat {
                self.separator_position();
            }
            self.error_here(DiagnosticKind::UnexpectedToken);
            self.bump_as_error();
            if self.expr_starts() {
                self.rejected(Self::parse_expr);
            }
        }
    }

    fn parse_items(
        &mut self,
        first: Option<Built<Expr>>,
        field: u16,
        parse_element: fn(&mut Self) -> Built<Expr>,
    ) -> ArrayContents {
        let Some(first) = first else {
            return ArrayContents::List(Default::default());
        };
        if let Some(separator) = self.eat(TokenKind::Semi) {
            return ArrayContents::Repeat {
                value: first.node,
                separator,
                count: self.parse_expr().node,
            };
        }
        if !self.at(TokenKind::Comma) {
            return ArrayContents::List(
                vec![ListEntry {
                    element: first.node,
                    separator: None,
                }]
                .into(),
            );
        }
        // The comma is still pending. Build one list without copying its tail.
        let mut first = Some(first);
        let (elements, _) = self.list(
            TokenKind::RBracket,
            Self::expr_starts,
            |parser| first.take().unwrap_or_else(|| parse_element(parser)),
            field,
            0,
        );
        ArrayContents::List(elements)
    }
}
