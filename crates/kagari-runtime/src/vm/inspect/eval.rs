//! Tier 1 operates on the selected frame only. Parsed expressions contain no
//! slots, types from a particular image, or references into the managed heap.

mod literal;
mod parser;
#[cfg(test)]
mod tests;

use std::{
    fmt::{self, Write},
    ptr,
};

use kagari_bytecode::word::numeric::{NumericBinaryOp as Op, NumericOp};
use kagari_types::{
    scalar::BuiltinType as Kind,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use self::{literal::Number, parser::Parser};
use super::{MAX_DEPTH, Node, Path, View, frame_at, value::Data};
use crate::{
    debugger::{InspectPolicy, MAX_TEXT},
    vm::{
        CallFrame, Execution,
        debug::binding,
        text::{write_debug_string, write_scalar},
    },
};

const MAX_NODES: usize = 256;
const MAX_WORK: usize = 65_536;
const BUDGET: &str = "debug expression budget exceeded";
const INVALID: &str = "invalid operands for intrinsic operator";
const UNAVAILABLE: &str = "debug value unavailable";

#[derive(Debug, Clone)]
pub(crate) struct Expression(Expr);

#[derive(Debug, Clone)]
pub(crate) struct Template(Vec<Part>);

#[derive(Debug, Clone)]
enum Part {
    Text(String),
    Hole(Expr),
}

#[derive(Debug, Clone)]
enum Expr {
    Name(String),
    Scalar(Kind, u64),
    Number(Number),
    Text(String),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Len(Box<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Binary(Binary, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, Copy)]
enum Binary {
    And,
    Or,
    Scalar(Op),
}

impl Expression {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        Parser::new(text)?.expression().map(Self)
    }

    pub(crate) fn evaluate(
        &self,
        exec: &Execution<'_>,
        depth: usize,
        policy: InspectPolicy,
    ) -> Result<String, String> {
        let mut frame = Frame::new(exec, depth, policy)?;
        let mut output = Output::default();
        frame.render(&self.0, &mut output, true)?;
        Ok(output.0)
    }

    pub(crate) fn condition(
        &self,
        exec: &Execution<'_>,
        depth: usize,
        policy: InspectPolicy,
    ) -> Result<bool, String> {
        Frame::new(exec, depth, policy)?.boolean(&self.0)
    }
}

impl Template {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        Parser::new(text)?.template().map(Self)
    }

    pub(crate) fn evaluate(
        &self,
        exec: &Execution<'_>,
        depth: usize,
        policy: InspectPolicy,
    ) -> Result<String, String> {
        let mut frame = Frame::new(exec, depth, policy)?;
        let mut output = Output::default();
        for part in &self.0 {
            match part {
                Part::Text(text) => output.write_str(text).map_err(|_| BUDGET)?,
                Part::Hole(expr) => frame.render(expr, &mut output, false)?,
            }
        }
        Ok(output.0)
    }
}

#[derive(Default)]
struct Output(String);

impl Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if text.len() > MAX_TEXT - self.0.len() {
            return Err(fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}

struct Frame<'a, 'vm> {
    exec: &'a Execution<'vm>,
    frame: CallFrame,
    depth: usize,
    view: View<'a, 'vm>,
    private: bool,
    remaining: usize,
}

impl<'a, 'vm> Frame<'a, 'vm> {
    fn new(
        exec: &'a Execution<'vm>,
        depth: usize,
        mut policy: InspectPolicy,
    ) -> Result<Self, String> {
        let frame = frame_at(exec, depth).map_err(|_| "frame unavailable")?;
        policy.host_getters = false;
        Ok(Self {
            exec,
            frame,
            depth,
            view: View::new(exec, frame, policy, exec.cancel),
            private: policy.private_script_fields,
            remaining: MAX_WORK,
        })
    }

    fn charge(&mut self, work: usize) -> Result<(), String> {
        self.exec
            .cancel
            .check()
            .map_err(|_| "evaluation cancelled")?;
        self.remaining = self.remaining.checked_sub(work).ok_or(BUDGET)?;
        Ok(())
    }

    fn record(&mut self, name: &str) -> Result<Option<usize>, String> {
        let body = self.exec.body(self.frame);
        let locals = body.debug_locals();
        self.charge(locals.len())?;
        let Some((local, _)) = binding(body, self.frame, name) else {
            return Ok(None);
        };
        Ok(locals.iter().position(|item| ptr::eq(item, local)))
    }

    // View::child takes a visible ordinal, not a physical field offset. Find
    // just that ordinal without loading unrelated fields or walking Host paths.
    fn field(&mut self, ty: &Ty, name: &str) -> Result<Option<(usize, Ty)>, String> {
        let (TyKind::Struct(id) | TyKind::ValueStruct(id)) = ty.kind() else {
            return Ok(None);
        };
        let descriptors = self.exec.resolved(self.frame).descriptors;
        let fields = descriptors
            .aggregates
            .struct_fields(id)
            .ok_or(UNAVAILABLE)?;
        self.charge(fields.len())?;
        Ok(fields
            .iter()
            .filter(|field| self.private || field.visibility == Visibility::Public)
            .enumerate()
            .find(|(_, field)| field.name == name)
            .map(|(index, field)| (index, field.ty.clone())))
    }

    // Right-hand metadata can constrain literals on the left. Never read a
    // value, execute an index or report a missing name during this lookahead.
    fn hint(&mut self, expr: &Expr) -> Result<Option<Ty>, String> {
        self.charge(1)?;
        Ok(match expr {
            Expr::Name(name) => self.record(name)?.map(|record| {
                self.exec
                    .body(self.frame)
                    .debug_local_type(record)
                    .storage
                    .semantic_type()
                    .clone()
            }),
            Expr::Scalar(kind, _) => Some(Ty::builtin(*kind)),
            Expr::Len(_) => Some(Ty::builtin(Kind::U64)),
            Expr::Neg(inner) | Expr::Not(inner) => self.hint(inner)?,
            Expr::Field(parent, name) => match self.hint(parent)? {
                Some(ty) => self.field(&ty, name)?.map(|(_, ty)| ty),
                None => None,
            },
            Expr::Index(parent, index) => match self.hint(parent)?.as_ref().map(Ty::kind) {
                Some(TyKind::Array(item)) => Some(item.as_ref().clone()),
                Some(TyKind::Tuple(items)) => {
                    tuple_index(index).and_then(|i| items.get(i).cloned())
                }
                _ => None,
            },
            Expr::Binary(Binary::Scalar(op), left, right) if !comparison(*op) => {
                match self.hint(left)? {
                    None if !shift(*op) => self.hint(right)?,
                    ty => ty,
                }
            }
            _ => None,
        })
    }

    fn boolean(&mut self, expr: &Expr) -> Result<bool, String> {
        let node = self.eval(expr, None)?;
        match (node.ty.kind(), node.data) {
            (TyKind::Builtin(Kind::Bool), Data::Scalar(bits)) => Ok(bits != 0),
            _ => Err("expected a boolean condition".into()),
        }
    }

    fn eval(&mut self, expr: &Expr, expected: Option<Kind>) -> Result<Node, String> {
        self.charge(1)?;
        let node = match expr {
            Expr::Name(name) => {
                let record = self.record(name)?.ok_or("unknown or unavailable local")?;
                self.view
                    .local(&Path {
                        parked: None,
                        depth: self.depth,
                        record,
                        children: Vec::new(),
                    })
                    .map_err(|_| UNAVAILABLE)?
            }
            Expr::Field(parent, name) => {
                let parent = self.eval(parent, None)?;
                let (ordinal, _) = self.field(&parent.ty, name)?.ok_or("field unavailable")?;
                self.view
                    .child(&parent, ordinal, false)
                    .map_err(|_| UNAVAILABLE)?
                    .1
            }
            Expr::Index(parent, index) => {
                let parent = self.eval(parent, None)?;
                let position = match parent.ty.kind() {
                    TyKind::Array(_) => {
                        let node = self.eval(index, Some(Kind::U64))?;
                        let (Kind::U64, bits) = scalar_bits(&node)? else {
                            return Err("expected a u64 array index".into());
                        };
                        usize::try_from(bits).map_err(|_| "index out of bounds")?
                    }
                    TyKind::Tuple(_) => {
                        let position =
                            tuple_index(index).ok_or("expected a literal tuple index")?;
                        self.charge(position)?;
                        position
                    }
                    _ => return Err("intrinsic indexing unavailable".into()),
                };
                if position >= self.view.count(&parent).map_err(|_| UNAVAILABLE)? {
                    return Err("index out of bounds".into());
                }
                self.view
                    .child(&parent, position, false)
                    .map_err(|_| UNAVAILABLE)?
                    .1
            }
            Expr::Len(parent) => {
                let parent = self.eval(parent, None)?;
                let len = match parent.ty.kind() {
                    TyKind::Array(_) => self.view.count(&parent).map_err(|_| UNAVAILABLE)?,
                    TyKind::Builtin(Kind::String) => self.text(&parent)?.len(),
                    _ => return Err("intrinsic length unavailable".into()),
                };
                scalar(Kind::U64, len as u64)
            }
            Expr::Scalar(kind, bits) => scalar(*kind, *bits),
            Expr::Number(number) => {
                let (kind, bits) = number.resolve(expected)?;
                scalar(kind, bits)
            }
            Expr::Text(text) => Node {
                ty: Ty::builtin(Kind::String),
                data: Data::Text(text.clone()),
                place: None,
            },
            Expr::Neg(inner) | Expr::Not(inner) => {
                let (kind, bits) = scalar_bits(&self.eval(inner, expected)?)?;
                let op = if matches!(expr, Expr::Neg(_)) {
                    NumericOp::Neg(kind)
                } else if kind == Kind::Bool {
                    NumericOp::Not
                } else {
                    NumericOp::BitNot(kind)
                };
                self.numeric(op, bits, 0)?
            }
            Expr::Binary(Binary::And, left, right) => {
                boolean(self.boolean(left)? && self.boolean(right)?)
            }
            Expr::Binary(Binary::Or, left, right) => {
                boolean(self.boolean(left)? || self.boolean(right)?)
            }
            Expr::Binary(Binary::Scalar(op), left, right) => {
                self.binary(*op, left, right, expected)?
            }
        };
        if let Data::Missing(reason) = node.data {
            return Err(reason.into());
        }
        Ok(node)
    }

    fn binary(
        &mut self,
        op: Op,
        left: &Expr,
        right: &Expr,
        expected: Option<Kind>,
    ) -> Result<Node, String> {
        let mut context = if comparison(op) { None } else { expected };
        if context.is_none() && !shift(op) && contextual(left) {
            context = self.hint(right)?.as_ref().and_then(builtin);
        }
        let lhs = self.eval(left, context)?;
        let context = if shift(op) { None } else { builtin(&lhs.ty) };
        let rhs = self.eval(right, context)?;
        if builtin(&lhs.ty) == Some(Kind::String) && builtin(&rhs.ty) == Some(Kind::String) {
            let a = self.text(&lhs)?;
            let b = self.text(&rhs)?;
            self.charge(a.len().min(b.len()))?;
            return Ok(boolean(match op {
                Op::Eq => a == b,
                Op::NotEq => a != b,
                Op::Lt => a < b,
                Op::Le => a <= b,
                Op::Gt => a > b,
                Op::Ge => a >= b,
                _ => return Err(INVALID.into()),
            }));
        }
        let (input, a) = scalar_bits(&lhs)?;
        let (rhs, b) = scalar_bits(&rhs)?;
        self.numeric(NumericOp::Binary { op, input, rhs }, a, b)
    }

    fn numeric(&self, op: NumericOp, a: u64, b: u64) -> Result<Node, String> {
        let contract = op.contract().ok_or(INVALID)?;
        let overflow = self.exec.body(self.frame).overflow;
        let bits = contract
            .evaluation
            .evaluate(a, b, overflow)
            .map_err(|e| e.to_string())?;
        Ok(scalar(contract.output, bits))
    }

    fn text<'b>(&self, node: &'b Node) -> Result<&'b str, String>
    where
        'a: 'b,
    {
        match &node.data {
            Data::Text(text) => Ok(text),
            Data::Ref(slot) if builtin(&node.ty) == Some(Kind::String) => {
                // SAFETY: View checked the exact String path. The published
                // banks keep it live and this immutable execution excludes GC.
                let exec = self.exec;
                unsafe { exec.heap.string(*slot) }.map_err(|_| UNAVAILABLE.into())
            }
            _ => Err(UNAVAILABLE.into()),
        }
    }

    fn render(&mut self, expr: &Expr, out: &mut Output, debug: bool) -> Result<(), String> {
        let node = self.eval(expr, None)?;
        match builtin(&node.ty) {
            Some(Kind::String) => {
                let text = self.text(&node)?;
                if debug {
                    write_debug_string(out, text)
                } else {
                    out.write_str(text)
                }
            }
            Some(kind) => write_scalar(out, kind, scalar_bits(&node)?.1, debug),
            None => {
                if let TyKind::Struct(id) | TyKind::ValueStruct(id) = node.ty.kind() {
                    let descriptors = self.exec.resolved(self.frame).descriptors;
                    self.charge(
                        descriptors
                            .aggregates
                            .struct_fields(id)
                            .ok_or(UNAVAILABLE)?
                            .len(),
                    )?;
                }
                // Inspection can show an unavailable preview; evaluation must
                // fail rather than interpolate that preview as a real value.
                if matches!(node.ty.kind(), TyKind::Array(_) | TyKind::Enum(_)) {
                    self.view.count(&node).map_err(|_| UNAVAILABLE)?;
                }
                let (_, summary, _, _) = self.view.summary(&node).map_err(|_| UNAVAILABLE)?;
                out.write_str(&summary)
            }
        }
        .map_err(|_| BUDGET.into())
    }
}

fn builtin(ty: &Ty) -> Option<Kind> {
    match ty.kind() {
        TyKind::Builtin(kind) => Some(*kind),
        _ => None,
    }
}

fn scalar(kind: Kind, bits: u64) -> Node {
    Node {
        ty: Ty::builtin(kind),
        data: Data::Scalar(bits),
        place: None,
    }
}

fn boolean(value: bool) -> Node {
    scalar(Kind::Bool, u64::from(value))
}

fn scalar_bits(node: &Node) -> Result<(Kind, u64), String> {
    match (builtin(&node.ty), &node.data) {
        (Some(kind), Data::Scalar(bits)) => Ok((kind, *bits)),
        _ => Err(INVALID.into()),
    }
}

fn tuple_index(expr: &Expr) -> Option<usize> {
    match expr {
        Expr::Number(Number::Integer {
            negative: false,
            magnitude,
        }) => usize::try_from(*magnitude).ok(),
        _ => None,
    }
}

fn contextual(expr: &Expr) -> bool {
    match expr {
        Expr::Number(_) => true,
        Expr::Neg(inner) | Expr::Not(inner) => contextual(inner),
        Expr::Binary(Binary::Scalar(op), left, right) => {
            !comparison(*op) && contextual(left) && (shift(*op) || contextual(right))
        }
        _ => false,
    }
}

fn shift(op: Op) -> bool {
    matches!(op, Op::Shl | Op::Shr)
}

fn comparison(op: Op) -> bool {
    matches!(op, Op::Eq | Op::NotEq | Op::Lt | Op::Le | Op::Gt | Op::Ge)
}
