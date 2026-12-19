use super::{ClosureEntry, Rule, VerifiedVTableAbi, VerifyError};
use crate::{
    catalog::{callee, graph::Graph},
    program::{
        CompactFunction, CompactModule, CompactProgram, ModuleRef,
        contract::{BodyRole, Row},
    },
};
use kagari_types::{callable::Signature, ty::Ty};
use std::collections::HashMap;

pub(super) struct Product<'a> {
    graph: Graph<'a>,
    closures: &'a [Option<ClosureEntry>],
    vtables: &'a [Vec<VerifiedVTableAbi>],
}

impl<'a> Product<'a> {
    pub(super) fn new(
        graph: Graph<'a>,
        closures: &'a [Option<ClosureEntry>],
        vtables: &'a [Vec<VerifiedVTableAbi>],
    ) -> Self {
        Self {
            graph,
            closures,
            vtables,
        }
    }

    pub(super) fn module(&self, index: usize) -> &'a CompactModule {
        &self.graph.program.modules[index]
    }

    pub(super) fn interface_vtable(
        &self,
        owner: usize,
        index: u32,
    ) -> Result<&VerifiedVTableAbi, VerifyError> {
        // Appended physical suppliers have no operand index in P3.
        if self.graph.patch.is_some_and(|facts| {
            facts.tables.contains(&Row {
                owner: ModuleRef::new(owner),
                index,
            })
        }) {
            return Err(Rule::Link.invalid("interface table index"));
        }
        self.vtables
            .get(owner)
            .and_then(|tables| tables.get(index as usize))
            .ok_or(Rule::Link.invalid("compact interface vtable index"))
    }

    pub(super) fn graph(&self) -> &Graph<'a> {
        &self.graph
    }

    pub(super) fn into_layouts(self) -> HashMap<Ty, Row> {
        self.graph.into_layouts()
    }

    pub(super) fn program(&self) -> &'a CompactProgram {
        self.graph.program
    }

    pub(super) fn closure(&self, index: usize) -> Option<&'a ClosureEntry> {
        self.closures.get(index)?.as_ref()
    }

    pub(super) fn named_value(
        &self,
        owner: usize,
        target: u32,
    ) -> Result<&'a Signature, VerifyError> {
        Ok(callee(&self.graph, owner, target)?.signature)
    }

    pub(super) fn future_body(
        &self,
        owner: usize,
        target: u32,
    ) -> Result<&'a CompactFunction, VerifyError> {
        self.graph
            .program
            .functions
            .get(target as usize)
            .filter(|body| {
                body.role == BodyRole::Resume
                    && *body.identity.module() == self.module(owner).identity
            })
            .ok_or(Rule::Link.invalid("MakeFuture target must be a local resume body"))
    }
}
