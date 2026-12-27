//! Structural edits for keywords and closures. The protocol layer renders relative
//! indentation and line breaks, and keeps the ordinary spelling for plain text.

use super::{CompletionCandidate, CompletionKind, CompletionSite, Insertion, NameRole, SiteKind};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_syntax::{
    ast::{borrow::AstNode, visit::NodeRef},
    token::TokenKind,
};
use std::fmt::Write;

pub(super) fn accepts_expression(site: &CompletionSite<'_>) -> bool {
    matches!(
        site.following,
        None | Some(
            TokenKind::Eof
                | TokenKind::RBrace
                | TokenKind::Semi
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::Comma
        )
    )
}

/// Context supplies the parameter types. Each name and the body get a tab stop.
pub(super) fn closure(arity: usize, cancel: &CancellationToken) -> Result<String, Cancelled> {
    let mut text = String::from("|");
    for index in 1..=arity {
        cancel.check()?;
        if index > 1 {
            text.push_str(", ");
        }
        if arity == 1 {
            text.push_str("${1:arg}");
        } else {
            write!(text, "${{{index}:arg{index}}}").expect("write to String");
        }
    }
    text.push_str("| { $0 }");
    Ok(text)
}

pub(super) fn attach(site: &CompletionSite<'_>, candidates: &mut Vec<CompletionCandidate>) {
    let SiteKind::Names(role) = site.kind else {
        return;
    };
    let statement = matches!(role, NameRole::Statement | NameRole::AfterIf);
    let previous = site.previous.map(|token| token.lexical_kind());
    let end = matches!(
        site.following,
        None | Some(TokenKind::Eof | TokenKind::RBrace)
    );
    let semicolon = site.following == Some(TokenKind::Semi);
    let expression_slot = accepts_expression(site);
    let mut async_fn = None;
    let mut if_else = None;
    let mut if_val = None;
    let mut while_val = None;
    let mut val_else = None;
    for item in candidates
        .iter_mut()
        .filter(|item| item.kind == CompletionKind::Keyword)
    {
        if site.needs_separator {
            item.insertion = Some(format!("{} ", item.label));
        }
        let sibling = site.sibling(&item.label);
        let expression = expression_slot || sibling;
        let template = match item.label.as_str() {
            "fn" if end || semicolon || sibling => {
                let Some((function, asynchronous)) = functions(site, statement, semicolon) else {
                    continue;
                };
                async_fn = asynchronous;
                function
            }
            "struct" if end || sibling => "struct $1 {\n    $0\n}",
            "enum" if end || sibling => "enum $1 {\n    $0\n}",
            "trait" if end || sibling => "trait $1 {\n    $0\n}",
            "impl" if end || sibling => "impl $1 {\n    $0\n}",
            "val" | "var" => {
                if let Some(template) = binding(site, role, item.label == "var", end, sibling) {
                    if statement && item.label == "val" {
                        val_else = Some(if semicolon {
                            "val $1 = $2 else {\n    $0\n}"
                        } else {
                            "val $1 = $2 else {\n    $0\n};"
                        });
                    }
                    item.choice = Insertion::Template(template.into());
                }
                continue;
            }
            // A match guard and an impl's 'for' only continue the existing head.
            "if" if expression && (role.is_value() || previous == Some(TokenKind::ElseKw)) => {
                if_else = Some("if $1 {\n    $2\n} else {\n    $0\n}");
                if_val = Some("if val $1 = $2 {\n    $0\n}");
                "if $1 {\n    $0\n}"
            }
            "for" if role.is_value() && expression => "for $1 in $2 {\n    $0\n}",
            "while" if expression => {
                while_val = Some("while val $1 = $2 {\n    $0\n}");
                "while $1 {\n    $0\n}"
            }
            "loop" if expression => "loop {\n    $0\n}",
            "match" if expression => "match $1 {\n    $2 => {\n        $0\n    },\n}",
            _ => continue,
        };
        item.choice = Insertion::Template(template.into());
    }
    for (label, snippet) in [
        ("async fn", async_fn),
        ("if else", if_else),
        ("if val", if_val),
        ("while val", while_val),
        ("val else", val_else),
    ] {
        if let Some(snippet) = snippet {
            let mut item = CompletionCandidate::plain(label, CompletionKind::Snippet);
            item.choice = Insertion::Template(snippet.into());
            candidates.push(item);
        }
    }
}

fn binding(
    site: &CompletionSite<'_>,
    role: NameRole,
    writable: bool,
    end: bool,
    sibling: bool,
) -> Option<&'static str> {
    let semicolon = site.following == Some(TokenKind::Semi);
    let (local, persistent, field) = if writable {
        (
            "var $1 = $2;$0",
            "var $1: $2 = $3;$0",
            if sibling {
                "var $1: $2,$0"
            } else {
                "var $1: $2$0"
            },
        )
    } else {
        (
            "val $1 = $2;$0",
            "val $1: $2 = $3;$0",
            if sibling {
                "val $1: $2,$0"
            } else {
                "val $1: $2$0"
            },
        )
    };
    match role {
        NameRole::Statement | NameRole::AfterIf if end || semicolon || sibling => {
            Some(terminated(local, semicolon))
        }
        NameRole::Condition if end || site.following == Some(TokenKind::LBrace) => {
            Some("val $1 = $2$0")
        }
        NameRole::Keywords(_)
            if site
                .previous
                .is_some_and(|token| token.lexical_kind() == TokenKind::StaticKw) =>
        {
            (end || semicolon || sibling).then(|| terminated(persistent, semicolon))
        }
        NameRole::Keywords(_) if end || sibling || site.following == Some(TokenKind::Comma) => {
            Some(field)
        }
        _ => None,
    }
}

// An existing semicolon is outside the replacement. In that case the implicit
// final cursor belongs immediately before it.
fn terminated(template: &'static str, semicolon: bool) -> &'static str {
    if semicolon {
        template.strip_suffix(";$0").expect("terminated template")
    } else {
        template
    }
}

fn functions(
    site: &CompletionSite<'_>,
    statement: bool,
    semicolon: bool,
) -> Option<(&'static str, Option<&'static str>)> {
    let previous = site.previous.map(|token| token.lexical_kind());
    let asynchronous = previous == Some(TokenKind::AsyncKw);
    let mut native = previous == Some(TokenKind::NativeKw);
    let mut trait_method = false;
    if !statement {
        for node in site.enclosing.iter().rev() {
            match node {
                NodeRef::FnDef(item) if asynchronous => native = item.is_native(),
                NodeRef::MethodDef(item) if asynchronous => native = item.is_native(),
                NodeRef::TraitDef(item) => {
                    trait_method = item.data().open.as_ref().is_some();
                    break;
                }
                NodeRef::BlockExpr(block)
                    if block.body_span().end > site.replacement.start
                        || block.data().close.as_ref().is_none() =>
                {
                    break;
                }
                _ => {}
            }
        }
    }
    let (function, with_async) = if native || trait_method {
        (
            terminated("fn $1($2);$0", semicolon),
            terminated("async fn $1($2);$0", semicolon),
        )
    } else if semicolon {
        return None;
    } else {
        ("fn $1($2) {\n    $0\n}", "async fn $1($2) {\n    $0\n}")
    };
    Some((
        function,
        (!asynchronous && !trait_method).then_some(with_async),
    ))
}
