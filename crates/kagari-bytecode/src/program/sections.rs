//! Optional descriptive and publication data. Nothing here grants execution access.
mod admit;

use super::{
    ModuleRef,
    contract::{Key, Row},
};
use kagari_exec::ids::FunctionRef;
use kagari_types::ty::Ty;

pub(crate) struct CheckedSections {
    pub(crate) reflection: bool,
    pub(crate) reload: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnostics {
    pub documents: Vec<Document>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub uri: String,
    pub byte_length: u32,
    pub fingerprint: [u8; 32],
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reload {
    pub recipes: Vec<Recipe>,
    pub demands: Vec<Demand>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    pub cell: Row,
    pub direct: Vec<u8>,
    pub bindings: Vec<Key>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Demand {
    Body(FunctionRef),
    Layout(Ty),
    Dispatch(Row),
    Import(Row),
    Static(Row),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub subject: Subject,
    pub name: String,
    pub attributes: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    Type(Ty),
    Function(FunctionRef),
    Field(Ty, u32),
    Variant(Ty, u32),
    Method(Ty, u32),
    Static(Row),
    Parameter(FunctionRef, u32),
    Module(ModuleRef),
}
