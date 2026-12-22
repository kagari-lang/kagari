//! One interpreter representation per application in a sealed environment.
//! The position of an enum field is relative to the selected alternative.
//! Tuple fields concatenate. A nested value is copied as a complete span.
use super::{
    logical::{Applications, Kind, Value},
    transport::GroupLayout,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, substitution::MAX_TYPE_DEPTH},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub const WORDS: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Width {
    pub roots: u8,
    pub scalars: u8,
}

/// Offset in the owner’s separate traced and untraced banks. These
/// coordinates are derived after admission and need no wire encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offset {
    pub roots: usize,
    pub scalars: usize,
}

impl Offset {
    pub fn plus(self, width: Width) -> Self {
        Self {
            roots: self.roots + usize::from(width.roots),
            scalars: self.scalars + usize::from(width.scalars),
        }
    }

    pub fn reserve(&mut self, width: Width) -> Self {
        let first = *self;
        *self = first.plus(width);
        first
    }
}

impl Width {
    pub const ROOT: Self = Self {
        roots: 1,
        scalars: 0,
    };
    pub const SCALAR: Self = Self {
        roots: 0,
        scalars: 1,
    };

    pub fn words(self) -> usize {
        usize::from(self.roots) + usize::from(self.scalars)
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            roots: self.roots.max(other.roots),
            scalars: self.scalars.max(other.scalars),
        }
    }

    fn append(&mut self, width: Self) {
        self.roots = self.roots.saturating_add(width.roots);
        self.scalars = self.scalars.saturating_add(width.scalars);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Part {
    Scalar(BuiltinType),
    Root,
    Value(Arc<Layout>),
}

impl Part {
    pub fn width(&self) -> Width {
        match self {
            Self::Scalar(_) => Width::SCALAR,
            Self::Root => Width::ROOT,
            Self::Value(value) => value.width,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Field {
    pub part: Part,
    /// Positions in the frame's selected case and in the ordinary heap tail.
    pub first: Width,
    pub tail: Width,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Case {
    pub fields: Box<[Field]>,
    pub tail: Width,
    /// Start of an unchanged pair of tail spans. A nested value needs
    /// recursive conversion between its heap edge and its frame components.
    pub copy_at: Option<Width>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    kind: Kind,
    depth: usize,
    pub width: Width,
    /// A machine group with the same field order and bank coordinates,
    /// selected from this exact application before either engine runs.
    pub transport: Option<GroupLayout>,
    pub cases: Box<[Option<Case>]>,
}

impl Layout {
    pub fn tagged(&self) -> bool {
        self.kind == Kind::Enum
    }

    pub fn product(&self) -> bool {
        self.kind == Kind::Product
    }

    pub fn case(&self, ordinal: u16) -> Option<&Case> {
        self.cases.get(usize::from(ordinal))?.as_ref()
    }
}

/// A missing entry is a single managed slot. In particular, VL1 immediates
/// and non-null niches remain complete values in the ordinary root bank.
#[derive(Default)]
pub struct Layouts(HashMap<Ty, Arc<Layout>>);

impl Layouts {
    /// `single` comes from the selected root width and installed providers.
    /// A failed proof, recursive occurrence or exhausted word budget keeps
    /// that application managed throughout this environment.
    pub fn derive(
        applications: &Applications,
        single: &HashSet<Ty>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut layouts = Self::default();
        for (ty, value) in &applications.ordered {
            cancel.check()?;
            if !single.contains(ty) {
                layouts.select(ty, value, applications, single, cancel)?;
            }
        }
        Ok(layouts)
    }

    pub fn get(&self, ty: &Ty) -> Option<&Arc<Layout>> {
        self.0.get(ty)
    }

    fn select(
        &mut self,
        ty: &Ty,
        value: &Value,
        applications: &Applications,
        single: &HashSet<Ty>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut depth = 1;
        let tagged = value.kind == Kind::Enum;
        let mut width = Width::default();
        let mut cases = Vec::with_capacity(value.cases.len());
        for variant in &value.cases {
            cancel.check()?;
            if !variant.inhabited() {
                cases.push(None);
                continue;
            }
            if variant.fields.len() > WORDS {
                return Ok(());
            }
            let mut first = Width {
                roots: 0,
                scalars: u8::from(tagged),
            };
            let mut tail = Width::default();
            let mut fields = Vec::with_capacity(variant.fields.len());
            for component in &variant.fields {
                // The ordinary frame conversion boxes nested fields. A
                // product's managed storage can flatten them instead.
                if value.kind == Kind::Product && !matches!(component.kind, Kind::Scalar(_)) {
                    return Ok(());
                }
                let part = match component.kind {
                    Kind::Scalar(ty) => Part::Scalar(ty),
                    Kind::Reference => Part::Root,
                    Kind::Enum if single.contains(&component.ty) => Part::Root,
                    Kind::Tuple | Kind::Enum | Kind::Product => {
                        let Some(child) = self.get(&component.ty) else {
                            return Ok(());
                        };
                        if child.depth >= MAX_TYPE_DEPTH {
                            return Ok(());
                        }
                        depth = depth.max(child.depth + 1);
                        Part::Value(Arc::clone(child))
                    }
                    Kind::Indirect => return Ok(()),
                };
                let field = Field { part, first, tail };
                first.append(field.part.width());
                tail.append(if matches!(field.part, Part::Scalar(_)) {
                    Width::SCALAR
                } else {
                    Width::ROOT
                });
                fields.push(field);
            }
            width = width.union(first);
            if width.words() > WORDS {
                return Ok(());
            }
            cases.push(Some(Case {
                fields: fields.into(),
                tail,
                copy_at: None,
            }));
        }
        // Keep payloads at the high end of the scalar bank. A shorter
        // alternative can share the same data position as a nested one
        // without turning the nested discriminant into user data.
        for case in cases.iter_mut().flatten() {
            cancel.check()?;
            if tagged && let Some(last) = case.fields.last() {
                let used = last.first.scalars + last.part.width().scalars;
                for field in &mut case.fields {
                    field.first.scalars += width.scalars - used;
                }
            }
            if !case
                .fields
                .iter()
                .any(|field| matches!(field.part, Part::Value(_)))
            {
                case.copy_at = Some(Width {
                    roots: 0,
                    scalars: width.scalars - case.tail.scalars,
                });
            }
        }
        if width.words() != 0 {
            // Both projections use declaration order and right-align
            // payloads. A nested enum represented by a single VM slot
            // instead of a scalar group changes the bank widths.
            let transport = applications
                .transport(ty, true, WORDS)
                .ok()
                .filter(|group| {
                    group.width() == usize::from(width.scalars)
                        && u8::from(group.has_root()) == width.roots
                });
            self.0.insert(
                ty.clone(),
                Arc::new(Layout {
                    kind: value.kind,
                    depth,
                    width,
                    transport,
                    cases: cases.into(),
                }),
            );
        }
        Ok(())
    }
}
