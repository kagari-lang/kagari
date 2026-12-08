//! The legacy reader retains its checked value handles and method bindings.
use kagari_exec::declarations::NativeDeclaration;

use crate::{
    error::{RuntimeError, trap::TrapReason},
    native::{
        binding::{NativeBinding, NativeResult},
        declarations::SelectedCall,
        interfaces::{Interface, binding::InterfaceMethod},
        selected_method::SelectedMethod,
        typed::NativeContext,
        value_handle::ScriptValue,
    },
};

use super::{Comparison, INCONSISTENT_LENGTH, Shape, equal};

type Equality = SelectedMethod<(ScriptValue, ScriptValue), bool>;

pub(super) fn binding(
    shape: Shape,
    declaration: &NativeDeclaration,
) -> NativeResult<NativeBinding> {
    let calls = declaration
        .callable_requirements
        .iter()
        .map(|required| SelectedCall::from_declaration(declaration, required))
        .collect::<NativeResult<Vec<_>>>()?;
    if calls.len() != shape.components() {
        return Err(RuntimeError::metadata_conflict(
            "collection comparison requirements",
        ));
    }
    Ok(NativeBinding::declared(
        declaration,
        move |cx, (left, right): (Interface, Interface)| {
            let left = Reader::interface(cx, left)?;
            let right = Reader::interface(cx, right)?;
            equal(
                &mut Legacy {
                    cx,
                    calls: &calls,
                    comparisons: Vec::new(),
                },
                shape,
                left,
                right,
            )
        },
    ))
}

struct Reader {
    value: Interface,
    len: InterfaceMethod<(), u64>,
    iter: InterfaceMethod<(), Interface>,
}

impl Reader {
    fn interface(cx: &mut NativeContext<'_>, value: Interface) -> NativeResult<Self> {
        let runtime = cx.runtime_mut();
        let len = value.member(runtime, "len")?;
        let len = runtime.bind_interface_method(&len)?;
        let iter = value.member(runtime, "iter")?;
        let iter = runtime.bind_interface_method(&iter)?;
        Ok(Self { value, len, iter })
    }
}

struct Cursor {
    value: Interface,
    next: InterfaceMethod<(), Option<ScriptValue>>,
}

struct Legacy<'a, 'call> {
    cx: &'a mut NativeContext<'call>,
    calls: &'a [SelectedCall],
    comparisons: Vec<Equality>,
}

impl Comparison for Legacy<'_, '_> {
    type Reader = Reader;
    type Cursor = Cursor;
    type Item = ScriptValue;
    type Error = RuntimeError;

    fn len(&mut self, reader: &Reader) -> NativeResult<u64> {
        reader.value.call(self.cx, &reader.len, ())
    }

    fn prepare_comparisons(&mut self) -> NativeResult<()> {
        self.comparisons = self
            .calls
            .iter()
            .map(|call| self.cx.selected_method(call))
            .collect::<NativeResult<_>>()?;
        Ok(())
    }

    fn cursor(&mut self, reader: &Reader) -> NativeResult<Cursor> {
        let value = reader.value.call(self.cx, &reader.iter, ())?;
        let member = value.member(self.cx.runtime_mut(), "next")?;
        let next = self.cx.runtime_mut().bind_interface_method(&member)?;
        Ok(Cursor { value, next })
    }

    fn next(&mut self, cursor: &Cursor) -> NativeResult<Option<ScriptValue>> {
        cursor.value.call(self.cx, &cursor.next, ())
    }

    fn pair(&mut self, item: &ScriptValue) -> NativeResult<[ScriptValue; 2]> {
        let (key, value) = item.decode::<(ScriptValue, ScriptValue)>(self.cx)?;
        Ok([key, value])
    }

    fn compare(
        &mut self,
        component: usize,
        a: &ScriptValue,
        b: &ScriptValue,
    ) -> NativeResult<bool> {
        self.comparisons[component].call(self.cx, (a.clone(), b.clone()))
    }

    fn poll(&self) -> NativeResult<()> {
        self.cx.poll()
    }

    fn inconsistent_length() -> RuntimeError {
        TrapReason::Provider(INCONSISTENT_LENGTH.into()).into()
    }

    fn allocation_failed(state: &'static str) -> RuntimeError {
        RuntimeError::resource_limit(state)
    }
}
