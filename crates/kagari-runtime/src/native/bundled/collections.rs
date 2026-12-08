//! Collection comparison over the legacy and Compact Native carriers.
mod readers;

use std::iter;

use kagari_exec::declarations::NativeDeclaration;

use crate::native::binding::{NativeBinding, NativeResult};

/// The authored Std collection interface and traversal policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    List,
    Set,
    Map,
}

impl Shape {
    /// Authored interface name for this family and access view.
    pub fn interface_name(self, mutable: bool) -> &'static str {
        match (self, mutable) {
            (Self::List, false) => "List",
            (Self::List, true) => "MutableList",
            (Self::Set, false) => "Set",
            (Self::Set, true) => "MutableSet",
            (Self::Map, false) => "Map",
            (Self::Map, true) => "MutableMap",
        }
    }

    pub(crate) fn components(self) -> usize {
        if self == Self::Map { 2 } else { 1 }
    }
}

/// Bind the legacy reader without changing the image's callable requirements.
pub fn binding(shape: Shape, declaration: &NativeDeclaration) -> NativeResult<NativeBinding> {
    readers::binding(shape, declaration)
}

pub(crate) const INCONSISTENT_LENGTH: &str =
    "collection iteration differs from its declared length";

pub(crate) trait Comparison {
    type Reader;
    type Cursor;
    type Item;
    type Error;

    fn len(&mut self, reader: &Self::Reader) -> Result<u64, Self::Error>;

    fn prepare_comparisons(&mut self) -> Result<(), Self::Error>;

    fn cursor(&mut self, reader: &Self::Reader) -> Result<Self::Cursor, Self::Error>;

    fn next(&mut self, cursor: &Self::Cursor) -> Result<Option<Self::Item>, Self::Error>;

    fn pair(&mut self, item: &Self::Item) -> Result<[Self::Item; 2], Self::Error>;

    fn compare(
        &mut self,
        component: usize,
        a: &Self::Item,
        b: &Self::Item,
    ) -> Result<bool, Self::Error>;

    fn poll(&self) -> Result<(), Self::Error>;

    fn inconsistent_length() -> Self::Error;

    fn allocation_failed(state: &'static str) -> Self::Error;
}

pub(crate) fn equal<C: Comparison>(
    cx: &mut C,
    shape: Shape,
    left: C::Reader,
    right: C::Reader,
) -> Result<bool, C::Error> {
    let count = cx.len(&left)?;
    if count != cx.len(&right)? {
        return Ok(false);
    }
    cx.prepare_comparisons()?;
    let left = cx.cursor(&left)?;
    let right = cx.cursor(&right)?;
    if shape == Shape::List {
        for _ in 0..count {
            let a = item(cx, &left)?;
            let b = item(cx, &right)?;
            if !cx.compare(0, &a, &b)? {
                return Ok(false);
            }
        }
        finish(cx, &left)?;
        finish(cx, &right)?;
        return Ok(true);
    }
    unordered(cx, shape, left, right, count)
}

fn item<C: Comparison>(cx: &mut C, cursor: &C::Cursor) -> Result<C::Item, C::Error> {
    cx.poll()?;
    cx.next(cursor)?.ok_or_else(C::inconsistent_length)
}

fn finish<C: Comparison>(cx: &mut C, cursor: &C::Cursor) -> Result<(), C::Error> {
    cx.poll()?;
    if cx.next(cursor)?.is_some() {
        return Err(C::inconsistent_length());
    }
    Ok(())
}

fn entries_equal<C: Comparison>(
    cx: &mut C,
    shape: Shape,
    a: &C::Item,
    b: &C::Item,
) -> Result<bool, C::Error> {
    if shape == Shape::Map {
        let [ak, av] = cx.pair(a)?;
        let [bk, bv] = cx.pair(b)?;
        Ok(cx.compare(0, &ak, &bk)? && cx.compare(1, &av, &bv)?)
    } else {
        cx.compare(0, a, b)
    }
}

fn push<C: Comparison, T>(values: &mut Vec<T>, value: T) -> Result<(), C::Error> {
    values
        .try_reserve(1)
        .map_err(|_| C::allocation_failed("collection comparison working state"))?;
    values.push(value);
    Ok(())
}

fn unordered<C: Comparison>(
    cx: &mut C,
    shape: Shape,
    left: C::Cursor,
    right: C::Cursor,
    count: u64,
) -> Result<bool, C::Error> {
    let mut items = Vec::new();
    for _ in 0..count {
        push::<C, _>(&mut items, item(cx, &right)?)?;
    }
    finish(cx, &right)?;
    let mut candidates = Vec::new();
    for _ in 0..count {
        let a = item(cx, &left)?;
        let mut matches = Vec::new();
        for (index, b) in items.iter().enumerate() {
            cx.poll()?;
            if entries_equal(cx, shape, &a, b)? {
                push::<C, _>(&mut matches, index)?;
            }
        }
        if matches.is_empty() {
            return Ok(false);
        }
        push::<C, _>(&mut candidates, matches)?;
    }
    finish(cx, &left)?;
    perfect_matching(cx, &candidates)
}

fn matching_state<C: Comparison, T: Copy>(
    cx: &C,
    value: T,
    count: usize,
) -> Result<Vec<T>, C::Error> {
    let mut values = iter::repeat_n(value, count);
    let mut state = Vec::new();
    loop {
        cx.poll()?;
        let Some(value) = values.next() else {
            return Ok(state);
        };
        cx.poll()?;
        state
            .try_reserve(1)
            .map_err(|_| C::allocation_failed("native collected values"))?;
        state.push(value);
    }
}

// Augmenting paths avoid greedily choosing the wrong value when a custom Map's
// lookup relation allows several keys equal under the helper's selected Eq.
fn perfect_matching<C: Comparison>(cx: &C, candidates: &[Vec<usize>]) -> Result<bool, C::Error> {
    let count = candidates.len();
    let mut owners: Vec<Option<usize>> = matching_state(cx, None, count)?;
    let mut matches: Vec<Option<usize>> = matching_state(cx, None, count)?;
    for start in 0..count {
        let mut parents: Vec<Option<usize>> = matching_state(cx, None, count)?;
        let mut visited = matching_state(cx, false, count)?;
        let mut queue = Vec::new();
        push::<C, _>(&mut queue, start)?;
        visited[start] = true;
        let mut head = 0;
        let mut free = None;
        while head < queue.len() && free.is_none() {
            let left = queue[head];
            head += 1;
            for &right in &candidates[left] {
                cx.poll()?;
                if parents[right].is_some() {
                    continue;
                }
                parents[right] = Some(left);
                if let Some(previous) = owners[right] {
                    if !visited[previous] {
                        visited[previous] = true;
                        push::<C, _>(&mut queue, previous)?;
                    }
                } else {
                    free = Some(right);
                    break;
                }
            }
        }
        let Some(mut right) = free else {
            return Ok(false);
        };
        loop {
            cx.poll()?;
            let left = parents[right].expect("visited matching edge");
            let previous = matches[left].replace(right);
            owners[right] = Some(left);
            let Some(previous) = previous else {
                break;
            };
            right = previous;
        }
    }
    Ok(true)
}
