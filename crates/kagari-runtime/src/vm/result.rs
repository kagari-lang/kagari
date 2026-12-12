use std::sync::Arc;

use kagari_bytecode::{
    program::{Origin, SlotBank},
    word::read::PreparedInstruction,
};

use crate::{
    code::CodeLease,
    heap::{
        GcError,
        error_origins::{ErrorFrame, ErrorSource, ErrorTrace},
    },
};

use super::{CallFrame, Execution, Fault, aggregate::TailAllocation};

const MAX_TRACE_FRAMES: usize = 128;
const MAX_SOURCE_URI_BYTES: usize = 4096;
// Both verified origin opcodes carry exact canonical Result applications.
// Their ABI fixes Ok to ordinal 0 and the reporting Err to ordinal 1.
const REPORTING_ERR: u16 = 1;

impl Execution<'_> {
    pub(super) fn make_result_err(
        &mut self,
        frame: CallFrame,
        dst: u32,
        bases: [u32; 2],
        tag: u16,
        counts: [usize; 2],
    ) -> Result<(), Fault> {
        debug_assert_eq!(tag, REPORTING_ERR);
        self.poll_tail(counts)?;
        let trace = self.capture_error_trace()?;
        let object =
            self.allocate_tail(frame, bases, counts, TailAllocation::Reporting(tag, trace))?;
        self.publish_tail(frame, dst, object);
        Ok(())
    }

    /// Core has already evaluated the payload, including any From call.
    /// The two input locals remain roots until publication. Unlike a window
    /// constructor this operation does not consume staged call arguments.
    pub(super) fn make_propagated_err(
        &mut self,
        frame: CallFrame,
        instruction: PreparedInstruction,
    ) -> Result<(), Fault> {
        let (bases, counts) = match instruction.extension().result_payload_bank() {
            SlotBank::Ref => ([instruction.c(), 0], [1, 0]),
            SlotBank::Scalar => ([0, instruction.c()], [0, 1]),
        };
        self.poll_tail(counts)?;
        let base = frame.ref_base as usize;
        let original = self.scratch.refs[base + instruction.b() as usize];
        // SAFETY: the reserved import verifies the exact original Result
        // and payload types. The variant is a dynamic property of the value.
        let actual = unsafe { self.heap.layout_tag(original) }?;
        if actual != REPORTING_ERR {
            return Err(Fault::WrongEnumVariant {
                expected: REPORTING_ERR,
                actual,
            });
        }
        // SAFETY: the verified original is live and no collection intervenes.
        let allocation = match unsafe { self.heap.error_trace(original) } {
            Some(trace) => TailAllocation::Reporting(REPORTING_ERR, Arc::clone(trace)),
            None => TailAllocation::Ordinary(REPORTING_ERR),
        };
        let result = self.allocate_tail(frame, bases, counts, allocation)?;
        self.scratch.refs[base + instruction.a() as usize] = result;
        Ok(())
    }

    pub(super) fn capture_error_trace(&self) -> Result<Arc<ErrorTrace>, Fault> {
        let stack = &self.scratch.frames;
        let count = stack.len().min(MAX_TRACE_FRAMES);
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(count)
            .map_err(|_| GcError::AllocationFailure)?;
        for &frame in stack.iter().rev().take(count) {
            let image = self.frame_lease(frame);
            let body = self.body(frame);
            let pc = frame.word_pc();
            let source = capture_source(image, body.origin(pc));
            frames.push(ErrorFrame {
                image_id: image.image_id(),
                epoch: image.epoch(),
                function: Arc::clone(&body.identity),
                pc,
                tail_calls_elided: frame.tail_calls_elided(),
                source,
            });
        }
        Ok(Arc::new(ErrorTrace {
            frames: frames.into_boxed_slice(),
            omitted_frames: stack.len() - count,
        }))
    }
}

pub(super) fn capture_source(image: &CodeLease, origin: Option<&Origin>) -> Option<ErrorSource> {
    let Some(Origin::Source { file, span }) = origin else {
        return None;
    };
    let document = image
        .source_document(*file)
        .expect("verified origin document");
    let end = document.uri.floor_char_boundary(MAX_SOURCE_URI_BYTES);
    Some(ErrorSource {
        uri: document.uri[..end].into(),
        fingerprint: document.fingerprint,
        span: span.clone(),
    })
}
