use std::mem;

use super::{BUDGET, Binary, Expr, Kind, MAX_DEPTH, MAX_NODES, MAX_TEXT, Op, Part, literal};

pub(super) struct Parser<'a> {
    rest: &'a str,
    remaining: usize,
}

impl<'a> Parser<'a> {
    pub(super) fn new(text: &'a str) -> Result<Self, String> {
        if text.len() > MAX_TEXT {
            return Err(BUDGET.into());
        }
        Ok(Self {
            rest: text,
            remaining: MAX_NODES,
        })
    }

    pub(super) fn expression(mut self) -> Result<Expr, String> {
        let (expr, _) = self.parse(0, 0)?;
        if !self.rest.is_empty() {
            return Err("unexpected input after debug expression".into());
        }
        Ok(expr)
    }

    pub(super) fn template(mut self) -> Result<Vec<Part>, String> {
        let mut parts = Vec::new();
        let mut text = String::new();
        while !self.rest.is_empty() {
            let end = self.rest.find(['{', '}']).unwrap_or(self.rest.len());
            text.push_str(&self.rest[..end]);
            self.rest = &self.rest[end..];
            if self.take("{{") {
                text.push('{');
            } else if self.take("}}") {
                text.push('}');
            } else if self.take("{") {
                if !text.is_empty() {
                    parts.push(Part::Text(mem::take(&mut text)));
                }
                // Let the expression parser consume quoted braces and escapes.
                let (expr, _) = self.parse(0, 0)?;
                self.expect("}")?;
                parts.push(Part::Hole(expr));
            } else if !self.rest.is_empty() {
                return Err("unmatched '}' in log template".into());
            }
        }
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        Ok(parts)
    }

    fn take(&mut self, token: &str) -> bool {
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: &str) -> Result<(), String> {
        self.space();
        self.take(token)
            .then_some(())
            .ok_or_else(|| format!("expected '{token}'"))
    }

    fn space(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn ident(&mut self) -> Result<&'a str, String> {
        self.space();
        if !self
            .rest
            .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            return Err("expected identifier or primitive literal".into());
        }
        let end = self
            .rest
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(self.rest.len());
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        Ok(name)
    }

    fn charge(&mut self) -> Result<(), String> {
        self.remaining = self.remaining.checked_sub(1).ok_or(BUDGET)?;
        Ok(())
    }

    // Limit parser recursion and the resulting tree independently: a left
    // associative chain or a long path otherwise has shallow parse recursion.
    fn parse(&mut self, min: u8, depth: usize) -> Result<(Expr, usize), String> {
        if depth >= MAX_DEPTH {
            return Err(BUDGET.into());
        }
        self.charge()?;
        self.space();
        let mut height = 1;
        let mut expr = if self.take("(") {
            self.space();
            if self.take(")") {
                Expr::Scalar(Kind::Unit, 0)
            } else {
                let (inner, h) = self.parse(0, depth + 1)?;
                self.expect(")")?;
                height = h;
                inner
            }
        } else if self.take("!") {
            let (inner, h) = self.parse(11, depth + 1)?;
            height = h + 1;
            Expr::Not(Box::new(inner))
        } else if self.take("-") {
            self.space();
            if self.starts_number() {
                literal::number(&mut self.rest, true)?
            } else {
                let (inner, h) = self.parse(11, depth + 1)?;
                height = h + 1;
                Expr::Neg(Box::new(inner))
            }
        } else if self.starts_number() {
            literal::number(&mut self.rest, false)?
        } else if self.take("\"") {
            literal::quoted(&mut self.rest, '"')?
        } else if self.take("'") {
            literal::quoted(&mut self.rest, '\'')?
        } else {
            match self.ident()? {
                "true" => Expr::Scalar(Kind::Bool, 1),
                "false" => Expr::Scalar(Kind::Bool, 0),
                name => Expr::Name(name.into()),
            }
        };
        loop {
            if height > MAX_DEPTH {
                return Err(BUDGET.into());
            }
            self.space();
            if self.take(".") {
                self.charge()?;
                let field = self.ident()?;
                self.space();
                expr = if field == "len" && self.take("(") {
                    self.expect(")")?;
                    Expr::Len(Box::new(expr))
                } else {
                    Expr::Field(Box::new(expr), field.into())
                };
            } else if self.take("[") {
                self.charge()?;
                let (index, h) = self.parse(0, depth + 1)?;
                self.expect("]")?;
                height = height.max(h);
                expr = Expr::Index(Box::new(expr), Box::new(index));
            } else if let Some((token, precedence, op)) = operator(self.rest)
                && precedence >= min
            {
                self.charge()?;
                self.rest = &self.rest[token.len()..];
                let (rhs, h) = self.parse(precedence + 1, depth + 1)?;
                height = height.max(h);
                expr = Expr::Binary(op, Box::new(expr), Box::new(rhs));
            } else {
                return Ok((expr, height));
            }
            height += 1;
        }
    }

    fn starts_number(&self) -> bool {
        self.rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
    }
}

fn operator(text: &str) -> Option<(&'static str, u8, Binary)> {
    const OPS: &[(&str, u8, Binary)] = &[
        ("||", 1, Binary::Or),
        ("&&", 2, Binary::And),
        ("==", 3, Binary::Scalar(Op::Eq)),
        ("!=", 3, Binary::Scalar(Op::NotEq)),
        ("<=", 4, Binary::Scalar(Op::Le)),
        (">=", 4, Binary::Scalar(Op::Ge)),
        ("<<", 8, Binary::Scalar(Op::Shl)),
        (">>", 8, Binary::Scalar(Op::Shr)),
        ("<", 4, Binary::Scalar(Op::Lt)),
        (">", 4, Binary::Scalar(Op::Gt)),
        ("|", 5, Binary::Scalar(Op::BitOr)),
        ("^", 6, Binary::Scalar(Op::BitXor)),
        ("&", 7, Binary::Scalar(Op::BitAnd)),
        ("+", 9, Binary::Scalar(Op::Add)),
        ("-", 9, Binary::Scalar(Op::Sub)),
        ("*", 10, Binary::Scalar(Op::Mul)),
        ("/", 10, Binary::Scalar(Op::Div)),
        ("%", 10, Binary::Scalar(Op::Rem)),
    ];
    OPS.iter()
        .copied()
        .find(|(token, _, _)| text.starts_with(*token))
}
