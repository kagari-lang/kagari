//! Scalar-only records. The heap owns occupancy and allocation, while this
//! immutable recipe relates the scalar bank to one aligned payload.
use super::{Encoding, Field, MAX_INLINE_WORDS, Part, Product, StorageLayouts};
use crate::{
    heap::ArrayKind,
    layout::logical::{Applications, Kind, Value},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::ty::{Ty, substitution::MAX_TYPE_DEPTH};
use std::{alloc::Layout, sync::Arc};

impl StorageLayouts {
    /// Children precede parents. Share nested recipes, including repeated
    /// subgraphs. Unknown and recursive edges retain ordinary managed storage.
    pub fn with_products(
        mut self,
        values: &Applications,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        for row in &values.ordered {
            cancel.check()?;
            let (ty, value) = (&row.ty, &row.value);
            if value.kind == Kind::Product
                && !self.entries.contains_key(ty)
                && value.cases[0].inhabited()
                && value.demand.roots == 0
                && value.demand.scalars <= MAX_INLINE_WORDS
                && let Some(plan) = self.product_layout(value, cancel)?
            {
                self.entries
                    .insert_mut(ty.clone(), Ok(Encoding::Product(self.products.len())));
                self.products.push_back_mut(plan);
            }
        }
        Ok(self)
    }

    pub fn shared_product(&self, ty: &Ty) -> Option<&Arc<Product>> {
        let Encoding::Product(index) = self.resolve(ty).ok()? else {
            return None;
        };
        self.products.get(index)
    }

    pub fn product_for(&self, ty: &Ty) -> Option<&Product> {
        self.shared_product(ty).map(Arc::as_ref)
    }

    fn product_layout(
        &self,
        value: &Value,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<Product>>, Cancelled> {
        let components = &value.cases[0].fields;
        if let [child] = &**components
            && child.kind == Kind::Product
        {
            return Ok(self.shared_product(&child.ty).cloned());
        }
        let mut fields = Vec::with_capacity(components.len());
        let mut layout = Layout::new::<()>();
        let mut depth = 1;
        for field in components {
            cancel.check()?;
            let (part, storage) = match field.kind {
                Kind::Scalar(_) => {
                    let scalar = ArrayKind::for_element(&field.ty);
                    let width = scalar.width();
                    (
                        Part::Scalar(scalar),
                        Layout::from_size_align(width, width.max(1)).expect("scalar layout"),
                    )
                }
                Kind::Product => {
                    let Some(child) = self.shared_product(&field.ty) else {
                        return Ok(None);
                    };
                    if child.words == 0 {
                        continue;
                    }
                    // Unit needs a scalar slot in a managed child, but
                    // contributes no bytes. Repeating such children would
                    // expand empty snapshots into an exponential word bank.
                    if child.stride() == 0 {
                        return Ok(None);
                    }
                    // Bound actual recursive codec and drop depth, independent of
                    // layout row ordering. A deeper edge stays managed.
                    if child.depth >= MAX_TYPE_DEPTH {
                        return Ok(None);
                    }
                    depth = depth.max(child.depth + 1);
                    (Part::Nested(Arc::clone(child)), child.layout)
                }
                _ => return Ok(None),
            };
            let Ok((extended, offset)) = layout.extend(storage) else {
                return Ok(None);
            };
            layout = extended;
            fields.push(Field { offset, part });
        }
        Ok(Some(Arc::new(Product {
            layout: layout.pad_to_align(),
            words: value.demand.scalars,
            depth,
            fields: fields.into_boxed_slice(),
        })))
    }
}

impl Product {
    pub fn words(&self) -> usize {
        self.words
    }

    pub fn stride(&self) -> usize {
        self.layout.size()
    }

    /// Declaration-ordered offsets for direct native loads and stores.
    /// A nested recipe does not expose its expanded sequence of leaves.
    pub fn scalar_fields(&self) -> Option<impl ExactSizeIterator<Item = (usize, ArrayKind)> + '_> {
        (self.depth == 1).then(|| {
            self.fields.iter().map(|field| {
                let Part::Scalar(kind) = field.part else {
                    unreachable!("flat product layout")
                };
                (field.offset, kind)
            })
        })
    }

    pub fn alignment(&self) -> usize {
        self.layout.align()
    }

    /// Read an initialized element into its exact scalar span.
    pub fn read(&self, bytes: &[u8], mut words: &mut [u64]) {
        for field in &self.fields {
            let src = &bytes[field.offset..];
            match &field.part {
                Part::Scalar(kind) => {
                    let width = kind.width();
                    let mut bits = [0u8; 8];
                    bits[..width].copy_from_slice(&src[..width]);
                    let word = u64::from_le_bytes(bits);
                    words[0] = if kind.signed() {
                        let shift = 64 - width * 8;
                        (((word << shift) as i64) >> shift) as u64
                    } else {
                        word
                    };
                    words = &mut words[1..];
                }
                Part::Nested(child) => {
                    let (current, rest) = words.split_at_mut(child.words);
                    child.read(&src[..child.stride()], current);
                    words = rest;
                }
            }
        }
    }

    /// Store a verified complete scalar span. The owner maintains vacancy.
    pub fn write(&self, bytes: &mut [u8], mut words: &[u64]) {
        for field in &self.fields {
            let dst = &mut bytes[field.offset..];
            match &field.part {
                Part::Scalar(kind) => {
                    let width = kind.width();
                    dst[..width].copy_from_slice(&words[0].to_le_bytes()[..width]);
                    words = &words[1..];
                }
                Part::Nested(child) => {
                    let (current, rest) = words.split_at(child.words);
                    child.write(&mut dst[..child.stride()], current);
                    words = rest;
                }
            }
        }
    }
}
