//! Source spellings shared by structured registration and standalone export.
use super::ModuleDecl;
use crate::declarations::FnDecl;
use kagari_common::{cancellation::CancellationToken, identifier::is_identifier};
use kagari_types::declaration::DeclarationError;

impl ModuleDecl {
    /// Reject names that cannot occupy their declared source position. Package IDs
    /// are opaque; only their aliases and logical module segments are identifiers.
    pub fn validate_source_names(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), DeclarationError> {
        let name = |text: &str| {
            cancel
                .check()
                .map_err(|_| DeclarationError("name validation cancelled".into()))?;
            is_identifier(text)
                .then_some(())
                .ok_or_else(|| DeclarationError(format!("invalid declaration identifier {text:?}")))
        };
        let function = |item: &FnDecl, method: bool| {
            name(&item.signature.name)?;
            for (index, param) in item.signature.params.iter().enumerate() {
                if !(method && index == 0 && param.name == "self") {
                    name(&param.name)?;
                }
            }
            Ok(())
        };
        self.identity
            .validate_source()
            .map_err(|err| DeclarationError(err.to_string()))?;
        for dependency in &self.dependencies {
            dependency
                .validate_source()
                .map_err(|err| DeclarationError(err.to_string()))?;
        }
        if let Some(alias) = &self.package_alias {
            name(alias)?;
        }
        for key in self.exports.keys() {
            name(&key.name)?;
        }
        for owner in &self.variant_exports {
            name(owner)?;
        }
        for ty in &self.types {
            name(&ty.name)?;
            for field in &ty.fields {
                name(&field.name)?;
            }
            for variant in &ty.variants {
                name(&variant.name)?;
                for label in variant.shape.labels().into_iter().flatten() {
                    name(label)?;
                }
            }
        }
        for item in &self.traits {
            name(&item.name)?;
            for id in item
                .associated_types
                .iter()
                .map(|member| &member.declaration)
                .chain(
                    item.associated_consts
                        .iter()
                        .map(|member| &member.declaration),
                )
            {
                let member = id
                    .name()
                    .ok_or_else(|| DeclarationError("missing associated member name".into()))?;
                name(member)?;
            }
            for method in &item.methods {
                function(method, true)?;
            }
        }
        for implementation in &self.implementations {
            for method in &implementation.methods {
                function(method, true)?;
            }
        }
        for item in &self.functions {
            function(item, false)?;
        }
        Ok(())
    }
}
