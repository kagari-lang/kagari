//! Offline inspection of independently verified Compact artifacts.

use std::{
    io::{self, Write},
    ops::Range,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{exec_types::GeneratedEntry, ids::FunctionRef};
use thiserror::Error;

use crate::compact::{
    artifact::{CompactArtifact, CompactArtifactError},
    program::{CompactFunction, Origin, SlotType},
    verify::VerifiedCompactProgram,
};

use super::{
    presentation::{DisplayContext, quoted},
    selection::definition_name,
};

/// A source-free view of one fully checked `.kbc` v2 envelope.
#[derive(Debug)]
pub struct PreparedDisassembly {
    program: VerifiedCompactProgram,
    fingerprint: u64,
    attached_source: bool,
}

#[derive(Debug, Error)]
pub enum DisassemblyError {
    #[error("cannot inspect Compact artifact: {}", quoted(&.0.to_string()))]
    Artifact(#[from] CompactArtifactError),

    #[error("cannot write disassembly: {}", quoted(&.0.to_string()))]
    Io(#[from] io::Error),

    #[error("invalid function slot {}; expected an in-range @<function-index>", quoted(.0))]
    InvalidSelector(String),

    #[error("function not found: {}", quoted(.0))]
    FunctionNotFound(String),

    #[error("ambiguous function {}\n  {}", quoted(.selector), .candidates.join("\n  "))]
    AmbiguousFunction {
        selector: String,
        candidates: Vec<String>,
    },
}

impl PreparedDisassembly {
    /// Check the full envelope and every body before accepting any filter.
    /// Neither verification nor inspection needs a host or opens source paths.
    pub fn from_bytes(bytes: &[u8], cancel: &CancellationToken) -> Result<Self, DisassemblyError> {
        let artifact = CompactArtifact::from_bytes(bytes, cancel)?;
        let fingerprint = artifact.executable_fingerprint();
        let (program, source) = artifact.into_parts();
        Ok(Self {
            program,
            fingerprint,
            attached_source: source.is_some(),
        })
    }

    /// Report the artifact summary and body signatures in global function-table order.
    pub fn write_directory(&self, writer: &mut impl Write) -> io::Result<()> {
        self.write_summary(writer)?;
        for index in 0..self.program.program().functions.len() {
            writeln!(writer, "{}", self.header(index))?;
        }
        Ok(())
    }

    /// Resolve the exact qualified name or artifact-local `@<function-index>`
    /// before writing output. Instruction locations are function-local word PCs.
    pub fn write_disassembly(
        &self,
        writer: &mut impl Write,
        selector: Option<&str>,
    ) -> Result<(), DisassemblyError> {
        let selected = self.select(selector)?;
        self.write_summary(writer)?;
        for index in selected {
            writeln!(writer, "\n{}", self.header(index))?;
            self.write_body(writer, index)?;
        }
        Ok(())
    }

    fn select(&self, selector: Option<&str>) -> Result<Range<usize>, DisassemblyError> {
        let functions = &self.program.program().functions;
        let Some(selector) = selector else {
            return Ok(0..functions.len());
        };
        if let Some(index) = selector.strip_prefix('@') {
            let invalid = || DisassemblyError::InvalidSelector(selector.to_owned());
            if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid());
            }
            let index = index.parse::<usize>().map_err(|_| invalid())?;
            return (index < functions.len())
                .then(|| index..index + 1)
                .ok_or_else(invalid);
        }
        let mut named = functions.iter().enumerate().filter(|(_, body)| {
            body.identity.generated.is_none()
                && definition_name(&body.identity.declaration) == selector
        });
        let Some((first, _)) = named.next() else {
            return Err(DisassemblyError::FunctionNotFound(selector.to_owned()));
        };
        let Some((second, _)) = named.next() else {
            return Ok(first..first + 1);
        };
        let candidates = [first, second]
            .into_iter()
            .chain(named.map(|(index, _)| index))
            .map(|index| self.header(index))
            .collect();
        Err(DisassemblyError::AmbiguousFunction {
            selector: selector.to_owned(),
            candidates,
        })
    }

    fn write_summary(&self, writer: &mut impl Write) -> io::Result<()> {
        let program = self.program.program();
        let context = DisplayContext;
        writeln!(
            writer,
            "artifact: format=2 validation=envelope+bytecode source={}",
            if self.attached_source {
                "attached"
            } else {
                "stripped"
            }
        )?;
        writeln!(writer, "executable_fingerprint: {:016x}", self.fingerprint)?;
        writeln!(
            writer,
            "root: {}",
            context.module(&program.modules[program.root.index()].identity)
        )?;
        writeln!(
            writer,
            "entry: {}",
            program
                .exports
                .entry
                .as_ref()
                .map_or_else(|| "none".into(), |id| context.definition(id))
        )?;
        writeln!(
            writer,
            "modules: {}, functions: {}",
            program.modules.len(),
            program.functions.len()
        )
    }

    fn header(&self, index: usize) -> String {
        let context = DisplayContext;
        let body = &self.program.program().functions[index];
        let identity = &body.identity;
        let name = context
            .protocol_helper(identity)
            .or_else(|| context.relocated_local(identity))
            .unwrap_or_else(|| {
                if let Some(GeneratedEntry::Closure { owner, site, kind }) =
                    identity.generated.as_deref()
                {
                    format!(
                        "{}::{kind:?}@{site}",
                        context.definition(&owner.declaration)
                    )
                } else {
                    context.definition(&identity.declaration)
                }
            });
        let render_types = |types: &[_]| {
            types
                .iter()
                .map(|ty| context.ty(ty))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let arguments = if identity.arguments.is_empty() {
            String::new()
        } else {
            format!("<{}>", render_types(&identity.arguments))
        };
        let instructions = self
            .program
            .instructions(FunctionRef::new(index))
            .expect("verified body index")
            .len();
        let prefix = if body.is_async { "async " } else { "" };
        format!(
            "{prefix}fn @{index} {name}{arguments}({}) -> {} ; instructions={instructions} words={}",
            render_types(&body.signature.params),
            context.ty(&body.signature.result),
            body.words.len()
        )
    }

    fn write_body(&self, writer: &mut impl Write, index: usize) -> io::Result<()> {
        let program = self.program.program();
        let body = &program.functions[index];
        write_banks(writer, body)?;
        let mut origins = body.debug.origins.iter().peekable();
        for instruction in self
            .program
            .instructions(FunctionRef::new(index))
            .expect("verified body index")
        {
            writeln!(writer, "  {instruction}")?;
            while let Some(record) =
                origins.next_if(|record| (record.pc as usize) < instruction.next_pc)
            {
                match &record.origin {
                    Origin::Synthetic => writeln!(writer, "    origin @{}: synthetic", record.pc)?,
                    Origin::Source { file, span } => {
                        let manifest = program
                            .source_manifest
                            .as_ref()
                            .expect("verified origin manifest");
                        let document = &manifest.documents[*file as usize];
                        writeln!(
                            writer,
                            "    origin @{}: {}:{}..{}",
                            record.pc,
                            quoted(&document.uri),
                            span.start,
                            span.end
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn write_banks(writer: &mut impl Write, body: &CompactFunction) -> io::Result<()> {
    let context = DisplayContext;
    for (name, slots, outgoing) in [
        ("ref", &body.refs, body.max_out_refs),
        ("scalar", &body.scalars, body.max_out_scalars),
    ] {
        writeln!(
            writer,
            "  {name}: {} locals, {outgoing} outgoing",
            slots.len()
        )?;
        for (index, slot) in slots.iter().enumerate() {
            let ty = context.ty(slot.semantic_type());
            match slot {
                SlotType::Value(_) => writeln!(writer, "    {name}[{index}]: {ty}")?,
                SlotType::Cell(_) => writeln!(writer, "    {name}[{index}]: cell<{ty}>")?,
            }
        }
    }
    Ok(())
}
