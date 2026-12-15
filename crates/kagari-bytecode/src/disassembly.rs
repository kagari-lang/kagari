//! Offline inspection of independently verified Compact artifacts.

mod descriptors;
mod presentation;
mod selection;

use std::{
    io::{self, Write},
    mem,
    ops::Range,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    exec_types::GeneratedEntry,
    ids::FunctionRef,
};
use thiserror::Error;

use crate::{
    artifact::{CompactArtifact, CompactArtifactError},
    program::{CompactFunction, Origin},
    verify::VerifiedCompactProgram,
    word::{DecodedInstruction, Opcode, Operands},
};
use kagari_types::ty::Ty;

use self::{
    presentation::{DisplayContext, quoted, values},
    selection::definition_name,
};

/// A source-free view of one fully checked package graph or application.
#[derive(Debug)]
pub struct PreparedDisassembly {
    program: VerifiedCompactProgram,
    fingerprint: u64,
    attached_source: bool,
    summary: Vec<String>,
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
        Self::from_bytes_with_dependencies(bytes, &[], cancel)
    }

    /// Resolve explicitly supplied packages before selecting any output.
    pub fn from_bytes_with_dependencies(
        bytes: &[u8],
        deps: &[&[u8]],
        cancel: &CancellationToken,
    ) -> Result<Self, DisassemblyError> {
        let mut artifact = CompactArtifact::from_bytes_with_dependencies(bytes, deps, cancel)?;
        let summary = mem::take(&mut artifact.summary);
        let fingerprint = artifact.executable_fingerprint();
        let (program, source) = artifact.into_parts();
        Ok(Self {
            program,
            fingerprint,
            attached_source: source.is_some(),
            summary,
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
        descriptors::write(writer, &self.program, selected.clone())?;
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
        for line in &self.summary {
            writeln!(writer, "{line}")?;
        }
        writeln!(writer, "executable_fingerprint: {:016x}", self.fingerprint)?;
        writeln!(writer, "integer_overflow: {:?}", program.overflow)?;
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
        for module in &program.modules {
            writeln!(writer, "module: {}", context.module(&module.identity))?;
        }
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
        let arguments = if identity.arguments.is_empty() {
            String::new()
        } else {
            format!("<{}>", context.type_list(&identity.arguments))
        };
        let instructions = self
            .program
            .instructions(FunctionRef::new(index))
            .expect("verified body index")
            .len();
        let prefix = if body.is_async { "async " } else { "" };
        let role = if identity.initializes_static(&identity.declaration) {
            " role=static-initializer"
        } else {
            ""
        };
        format!(
            "{prefix}fn @{index} {name}{arguments}({}) -> {} ; instructions={instructions} words={}{role}",
            context.type_list(&body.signature.params),
            context.ty(&body.signature.result),
            body.words.len()
        )
    }

    fn write_body(&self, writer: &mut impl Write, index: usize) -> io::Result<()> {
        let program = self.program.program();
        let body = &program.functions[index];
        let function = FunctionRef::new(index);
        write_banks(writer, body)?;
        if let Some(closure) = self.program.closure_entry(function) {
            let (refs, scalars) = closure.capture_counts();
            writeln!(writer, "  captures: {refs} refs, {scalars} scalars")?;
        }
        let owner = self
            .program
            .owner_module(function)
            .expect("verified body owner");
        let mut origins = body.debug.origins.iter().peekable();
        for instruction in self
            .program
            .instructions(function)
            .expect("verified body index")
        {
            write!(writer, "  {instruction}")?;
            descriptors::write_operand_names(writer, body, owner.index(), instruction)?;
            writeln!(writer)?;
            write_switch_cases(writer, body, instruction)?;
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

fn write_switch_cases(
    writer: &mut impl Write,
    body: &CompactFunction,
    instruction: &DecodedInstruction,
) -> io::Result<()> {
    let (Opcode::Switch, Operands::Index { index, .. }) =
        (instruction.opcode, instruction.operands)
    else {
        return Ok(());
    };
    let table = &body.switches[index as usize];
    let target = |offset: i32| {
        instruction
            .start_pc
            .checked_add_signed(offset as isize)
            .expect("verified Switch target")
    };
    let context = DisplayContext;
    for case in &table.cases {
        write!(
            writer,
            "    case -> {:04}: type={} literal=",
            target(case.offset),
            context.ty(&Ty::builtin(case.choice.ty))
        )?;
        values::literal(writer, &case.choice.value)?;
    }
    writeln!(writer, "    default -> {:04}", target(table.default))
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
    for local in &body.debug.locals {
        let bank = match local.bank {
            SlotBank::Ref => "ref",
            SlotBank::Scalar => "scalar",
        };
        writeln!(
            writer,
            "  local {}: {bank}[{}] words {}..{}",
            quoted(&local.name),
            local.slot,
            local.pcs.start,
            local.pcs.end
        )?;
    }
    Ok(())
}
