//! Walk the type operands of closed records independent of a pool or installer.

use super::{
    CompactFunction, CompactModule, CompactVTable,
    contract::{ExportTarget, Shape, View},
};
use kagari_types::{callable::Signature, ty::Ty};

impl CompactFunction {
    pub fn visit_types(&self, visit: &mut impl FnMut(&Ty)) {
        self.identity.arguments.iter().for_each(&mut *visit);
        signature(&self.signature, visit);
        for slot in self.refs.iter().chain(&self.scalars) {
            visit(slot.semantic_type());
        }
        for call in &self.interface_calls {
            visit(&Ty::interface(call.interface.clone()));
        }
    }
}

impl CompactModule {
    /// Visit every direct type operand, including those in definitions that
    /// need no instruction in their defining module.
    pub fn visit_types(&self, visit: &mut impl FnMut(&Ty)) {
        self.visit_non_view_types(visit);
        for view in &self.interfaces {
            view.visit_types(visit);
        }
    }

    pub(crate) fn visit_non_view_types(&self, visit: &mut impl FnMut(&Ty)) {
        self.structures
            .iter()
            .chain(&self.enumerations)
            .for_each(&mut *visit);
        for cell in &self.statics {
            cell.arguments.iter().for_each(&mut *visit);
            visit(&cell.contract.ty);
        }
        for row in &self.vtables {
            if let CompactVTable::Definition(table) = row {
                visit(&table.receiver);
                visit(&Ty::interface(table.view.clone()));
            }
        }
        for native in &self.native_imports {
            native.instance.arguments.iter().for_each(&mut *visit);
            signature(&native.signature, visit);
        }
        for field in &self.host_fields {
            visit(&field.owner);
            visit(&field.ty);
        }
        for export in &self.exports {
            match &export.target {
                ExportTarget::Type { ty, inputs } => {
                    visit(ty);
                    inputs.iter().for_each(&mut *visit);
                }
                ExportTarget::Member {
                    receiver,
                    arguments,
                    ..
                } => {
                    visit(receiver);
                    arguments.iter().for_each(&mut *visit);
                }
                _ => {}
            }
        }
        for layout in &self.layouts {
            visit(&layout.ty());
            match &layout.shape {
                Shape::Structure(item) => {
                    for field in &item.fields {
                        visit(&field.ty);
                    }
                }
                Shape::Enumeration { layout, .. } => {
                    for variant in &layout.variants {
                        variant.payload.iter().for_each(&mut *visit);
                    }
                }
                Shape::Service { binding, .. } => binding.arguments.iter().for_each(&mut *visit),
            }
        }
    }
}

impl View {
    pub(crate) fn visit_types(&self, visit: &mut impl FnMut(&Ty)) {
        visit(&Ty::interface(self.interface.clone()));
        for parent in &self.parents {
            visit(&Ty::interface(parent.clone()));
        }
        for method in &self.methods {
            signature(&method.signature, visit);
        }
    }
}

fn signature(sig: &Signature, visit: &mut impl FnMut(&Ty)) {
    sig.params.iter().for_each(&mut *visit);
    visit(&sig.result);
}
