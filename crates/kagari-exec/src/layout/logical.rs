//! Logical values in a sealed image. Paths descend through a case and
//! field ordinal at each level. Only the selected case contributes edges.
//! Counts are independent of any call convention or owner's vacancy code.
use super::{
    EnumLayout, StructLayout,
    transport::{GroupLayout, Managed},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::collections::{HashMap, HashSet};

/// Cardinality includes every valid bit pattern. A shared object is an
/// identity, so it cannot participate in a dense scalar code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum States {
    Exact(u128),
    Indirect,
    TooLarge,
}

impl States {
    pub fn scalar(ty: BuiltinType) -> Self {
        Self::Exact(match ty {
            BuiltinType::Never => 0,
            BuiltinType::Unit => 1,
            BuiltinType::Bool => 2,
            BuiltinType::Char => 0x110000 - 0x800,
            BuiltinType::F32 => 1 << 32,
            BuiltinType::F64 => 1 << 64,
            BuiltinType::String => return Self::Indirect,
            _ => {
                let (min, max) = ty.integer_bounds().expect("integer domain");
                (max - min + 1) as u128
            }
        })
    }

    fn combine(self, other: Self, op: fn(u128, u128) -> Option<u128>) -> Self {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => op(a, b).map_or(Self::TooLarge, Self::Exact),
            (Self::Indirect, _) | (_, Self::Indirect) => Self::Indirect,
            _ => Self::TooLarge,
        }
    }
}

/// Lane counts before applying a transport budget. Saturated counts
/// cannot be placed in any admitted bank.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Demand {
    pub scalars: usize,
    pub roots: usize,
}

impl Demand {
    fn append(&mut self, other: Self) {
        self.scalars = self.scalars.saturating_add(other.scalars);
        self.roots = self.roots.saturating_add(other.roots);
    }

    pub fn words(self) -> usize {
        self.scalars.saturating_add(self.roots)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Scalar(BuiltinType),
    Reference,
    Tuple,
    Product,
    Enum,
    /// Recursive or opaque. The exact type
    /// still supplies the checked managed conversion at this boundary.
    Indirect,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Component {
    pub ty: Ty,
    pub kind: Kind,
    pub first: Demand,
    pub demand: Demand,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Case {
    pub fields: Box<[Component]>,
    pub demand: Demand,
    pub states: States,
}

impl Case {
    pub fn inhabited(&self) -> bool {
        self.states != States::Exact(0)
    }
}

/// A tuple or value struct has one case and no discriminator. Enum cases are indexed
/// by their original ordinal, including impossible alternatives.
#[derive(Debug, PartialEq, Eq)]
pub struct Value {
    pub kind: Kind,
    pub cases: Box<[Case]>,
    pub demand: Demand,
    pub states: States,
}

impl Value {
    pub fn project(&self, case: usize, field: usize) -> Option<&Component> {
        self.cases
            .get(case)
            .filter(|c| c.inhabited())?
            .fields
            .get(field)
    }
}

impl EnumLayout {
    pub fn application(&self) -> Ty {
        Ty::enumeration(NominalTy {
            declaration: self.declaration.clone(),
            arguments: self.arguments.clone(),
            associated_types: Default::default(),
        })
    }
}

/// The logical value and its candidate carrier share one postorder row.
/// Binding and per-site frame capacity still belong to the consumer.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Application {
    pub ty: Ty,
    pub value: Value,
    pub carrier: Result<GroupLayout, Managed>,
}

/// The verifier owns this table. Projected bodies share it for the
/// lifetime of native compilation, including managed-only applications.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applications {
    index: HashMap<Ty, usize>,
    // Children precede parents. Cycles and unknown edges are Indirect.
    pub(super) ordered: Vec<Application>,
}

impl Applications {
    /// Walk definitions in declaration order using the caller's unique
    /// application index. Operand-only tuples have no definition row.
    pub fn derive<'a>(
        declarations: impl Iterator<Item = Ty>,
        product: impl Fn(&Ty) -> Option<&'a StructLayout>,
        enumeration: impl Fn(&Ty) -> Option<&'a EnumLayout>,
        uses: impl Iterator<Item = &'a Ty>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut builder = Builder {
            layouts: Self::default(),
            product: &product,
            enumeration: &enumeration,
            active: HashSet::new(),
            cancel,
        };
        for ty in declarations {
            cancel.check()?;
            builder.visit(&ty)?;
        }
        for ty in uses {
            cancel.check()?;
            if matches!(
                ty.kind(),
                TyKind::Tuple(_) | TyKind::ValueStruct(_) | TyKind::Enum(_)
            ) {
                builder.visit(ty)?;
            }
        }
        builder.layouts.bind_nested(cancel)?;
        Ok(builder.layouts)
    }

    pub fn get(&self, ty: &Ty) -> Option<&Value> {
        self.row(ty).map(|row| &row.value)
    }

    pub(super) fn row(&self, ty: &Ty) -> Option<&Application> {
        self.index.get(ty).map(|&i| &self.ordered[i])
    }
}

struct Builder<'a, 'b> {
    layouts: Applications,
    product: &'b dyn Fn(&Ty) -> Option<&'a StructLayout>,
    enumeration: &'b dyn Fn(&Ty) -> Option<&'a EnumLayout>,
    active: HashSet<Ty>,
    cancel: &'b CancellationToken,
}

impl Builder<'_, '_> {
    // Nominal edges can be much deeper than any individual type record.
    // Complete each application once and leave active back edges indirect.
    fn visit<'a>(&'a mut self, root: &'a Ty) -> Result<(), Cancelled> {
        if self.layouts.get(root).is_some() {
            return Ok(());
        }
        let mut stack = vec![(root, false)];
        while let Some((ty, finish)) = stack.pop() {
            self.cancel.check()?;
            if !finish {
                if self.layouts.get(ty).is_some() || !self.active.insert(ty.clone()) {
                    continue;
                }
                stack.push((ty, true));
                let mut schedule = |child: &'a Ty| {
                    self.cancel.check()?;
                    if matches!(
                        child.kind(),
                        TyKind::Tuple(_) | TyKind::ValueStruct(_) | TyKind::Enum(_)
                    ) {
                        stack.push((child, false));
                    }
                    Ok::<_, Cancelled>(())
                };
                match ty.kind() {
                    TyKind::Tuple(fields) => {
                        for child in fields.iter().rev() {
                            schedule(child)?;
                        }
                    }
                    TyKind::ValueStruct(_) => {
                        if let Some(layout) = (self.product)(ty) {
                            for field in layout.fields.iter().rev() {
                                schedule(&field.ty)?;
                            }
                        }
                    }
                    TyKind::Enum(_) => {
                        if let Some(layout) = (self.enumeration)(ty) {
                            for variant in layout.variants.iter().rev() {
                                self.cancel.check()?;
                                for member in variant.payload.iter().rev() {
                                    schedule(member)?;
                                }
                            }
                        }
                    }
                    _ => unreachable!(),
                }
                continue;
            }
            self.active.remove(ty);
            let mut cases = Vec::new();
            let kind = match ty.kind() {
                TyKind::Tuple(fields) => {
                    cases.push(self.case(fields.iter(), 0)?);
                    Kind::Tuple
                }
                TyKind::ValueStruct(_) => {
                    let Some(layout) = (self.product)(ty) else {
                        continue;
                    };
                    cases.push(self.case(layout.fields.iter().map(|field| &field.ty), 0)?);
                    Kind::Product
                }
                TyKind::Enum(_) => {
                    let Some(layout) = (self.enumeration)(ty) else {
                        continue;
                    };
                    for variant in &layout.variants {
                        self.cancel.check()?;
                        cases.push(self.case(variant.payload.iter(), 1)?);
                    }
                    Kind::Enum
                }
                _ => unreachable!(),
            };
            let mut demand = Demand::default();
            let mut states = States::Exact(0);
            for case in &cases {
                if case.inhabited() {
                    demand.scalars = demand.scalars.max(case.demand.scalars);
                    demand.roots = demand.roots.max(case.demand.roots);
                    states = states.combine(case.states, u128::checked_add);
                }
            }
            let value = Value {
                kind,
                cases: cases.into(),
                demand,
                states,
            };
            let carrier = Applications::direct_carrier(&value);
            self.layouts
                .index
                .insert(ty.clone(), self.layouts.ordered.len());
            self.layouts.ordered.push(Application {
                ty: ty.clone(),
                value,
                carrier,
            });
        }
        Ok(())
    }

    fn component(&self, ty: &Ty) -> (Kind, Demand, States) {
        let edge = |kind| {
            (
                kind,
                Demand {
                    scalars: 0,
                    roots: 1,
                },
                States::Indirect,
            )
        };
        match ty.kind() {
            TyKind::Builtin(BuiltinType::String) => edge(Kind::Reference),
            TyKind::Builtin(b) => (
                Kind::Scalar(*b),
                Demand {
                    scalars: usize::from(!ty.is_never()),
                    roots: 0,
                },
                States::scalar(*b),
            ),
            TyKind::Enum(_) | TyKind::Tuple(_) | TyKind::ValueStruct(_) => self
                .layouts
                .get(ty)
                .map_or_else(|| edge(Kind::Indirect), |v| (v.kind, v.demand, v.states)),
            _ => edge(Kind::Reference),
        }
    }

    fn case<'a>(
        &self,
        fields: impl ExactSizeIterator<Item = &'a Ty>,
        tag: usize,
    ) -> Result<Case, Cancelled> {
        let mut demand = Demand {
            scalars: tag,
            roots: 0,
        };
        let mut states = States::Exact(1);
        let mut components = Vec::with_capacity(fields.len());
        for ty in fields {
            self.cancel.check()?;
            let (kind, width, domain) = self.component(ty);
            components.push(Component {
                ty: ty.clone(),
                kind,
                first: demand,
                demand: width,
            });
            demand.append(width);
            states = if [states, domain].contains(&States::Exact(0)) {
                States::Exact(0)
            } else {
                states.combine(domain, u128::checked_mul)
            };
        }
        Ok(Case {
            fields: components.into(),
            states,
            demand,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Applications, Demand, EnumLayout, Kind, States};
    use crate::layout::{
        EnumVariantLayout,
        frame::{Layouts, Width},
        transport::{GroupLayout, Managed},
    };
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    };
    use kagari_types::{
        scalar::BuiltinType,
        ty::{NominalTy, Ty},
    };

    fn layout(root: &DefinitionId, name: &str, payloads: Vec<Vec<Ty>>) -> EnumLayout {
        let declaration = root.child(DefinitionKind::Enum, name, 0).unwrap();
        let variants = payloads
            .into_iter()
            .enumerate()
            .map(|(i, payload)| EnumVariantLayout {
                shape: Default::default(),
                payload,
                declaration: declaration
                    .child(DefinitionKind::Variant, "Case", i as u32)
                    .unwrap(),
            })
            .collect();
        EnumLayout {
            declaration,
            arguments: vec![],
            variants,
        }
    }

    #[test]
    fn activation_separates_alternatives_from_simultaneous_roots() {
        let root = DefinitionId::root(ModuleIdentity::single_file("actors.kgr")).unwrap();
        let object = |name| {
            Ty::structure(NominalTy {
                declaration: root.child(DefinitionKind::Struct, name, 0).unwrap(),
                arguments: vec![],
                associated_types: Default::default(),
            })
        };
        let player = object("Player");
        let enemy = object("Enemy");
        let int = Ty::builtin(BuiltinType::I32);
        let pair = Ty::tuple(vec![player.clone(), enemy.clone()]);
        let shared = layout(
            &root,
            "Target",
            vec![vec![player.clone()], vec![enemy.clone()]],
        );
        let nested = layout(&root, "Both", vec![vec![pair.clone()], vec![]]);
        let event = layout(
            &root,
            "Event",
            vec![
                vec![int.clone(), int.clone()],
                vec![],
                vec![pair.clone(), Ty::builtin(BuiltinType::Never)],
            ],
        );
        let scored = Ty::tuple(vec![player.clone(), int.clone(), int.clone()]);
        let triple = Ty::tuple(vec![int.clone(); 3]);
        let four = Ty::tuple(vec![int; 4]);
        let definitions = [&shared, &nested, &event];
        let values = Applications::derive(
            definitions.into_iter().map(EnumLayout::application),
            |_| None,
            |ty| definitions.into_iter().find(|def| def.application() == *ty),
            [&scored, &triple, &four].into_iter(),
            &CancellationToken::default(),
        )
        .unwrap();
        let target = values.get(&shared.application()).unwrap();
        assert_eq!(
            target.demand,
            Demand {
                scalars: 1,
                roots: 1
            }
        );
        assert_eq!(target.project(0, 0).unwrap().ty, player);
        assert_eq!(target.project(1, 0).unwrap().ty, enemy);
        assert_eq!(target.project(1, 0).unwrap().first.roots, 0);
        let both = values.get(&nested.application()).unwrap();
        assert_eq!(
            both.demand,
            Demand {
                scalars: 1,
                roots: 2
            }
        );
        assert_eq!(both.cases[1].demand.roots, 0);
        assert!(both.project(1, 0).is_none());
        let child = values.get(&both.project(0, 0).unwrap().ty).unwrap();
        assert_eq!(child.project(0, 1).unwrap().first.roots, 1);
        let hit = values.get(&event.application()).unwrap();
        assert_eq!(
            hit.demand,
            Demand {
                scalars: 3,
                roots: 0
            }
        );
        assert_eq!(hit.project(0, 1).unwrap().first.scalars, 2);
        assert!(!hit.cases[2].inhabited());
        assert!(hit.project(2, 0).is_none());
        assert_eq!(hit.states, States::Exact((1 << 64) + 1));
        let frames =
            Layouts::derive(&values, &Default::default(), &CancellationToken::default()).unwrap();
        let width = |ty: &Ty| frames.get(ty).map(|l| (l.width.roots, l.width.scalars));
        assert_eq!(width(&shared.application()), Some((1, 1)));
        assert_eq!(width(&pair), Some((2, 0)));
        assert_eq!(width(&nested.application()), Some((2, 1)));
        assert_eq!(width(&event.application()), Some((0, 3)));
        assert_eq!(width(&scored), Some((1, 2)));
        assert_eq!(width(&four), None);
        let field =
            |ty: &Ty, case, i: usize| frames.get(ty).unwrap().case(case).unwrap().fields[i].first;
        assert_eq!(field(&pair, 0, 1), Width::ROOT);
        assert_eq!(field(&shared.application(), 0, 0), Width::SCALAR);
        assert_eq!(field(&shared.application(), 1, 0), Width::SCALAR);
        let select = |ty: &Ty| values.transport(ty, true, 3);
        assert_eq!(select(&pair), Err(Managed::RootCapacity));
        assert_eq!(select(&shared.application()), Err(Managed::NoCarrier));
        assert_eq!(select(&event.application()), Err(Managed::NoCarrier));
        assert_eq!(values.get(&scored).unwrap().demand.words(), 3);
        assert_eq!(select(&scored), Err(Managed::NoCarrier));
        assert_eq!(select(&four), Err(Managed::WordBudget));
        assert_eq!(select(&triple).unwrap().width(), 3);
        assert_eq!(values.transport(&triple, false, 3), Err(Managed::NoBinding));
        assert_eq!(
            values.transport(&triple, true, 2),
            Err(Managed::FrameBudget)
        );
    }

    #[test]
    fn impossible_back_edge_does_not_hide_a_wide_payload() {
        let root = DefinitionId::root(ModuleIdentity::single_file("nested.kgr")).unwrap();
        let mut inner = layout(
            &root,
            "Inner",
            vec![vec![Ty::builtin(BuiltinType::I64)], vec![]],
        );
        let outer = layout(&root, "Outer", vec![vec![inner.application()]]);
        let void = layout(
            &root,
            "Void",
            vec![vec![outer.application(), Ty::builtin(BuiltinType::Never)]],
        );
        inner.variants[1].payload.push(void.application());
        let key = outer.application();
        let rows = [&inner, &outer, &void];
        let values = Applications::derive(
            rows.iter().map(|row| row.application()),
            |_| None,
            |ty| rows.into_iter().find(|row| &row.application() == ty),
            [].into_iter(),
            &CancellationToken::default(),
        )
        .unwrap();
        let GroupLayout::Nested { inner, .. } = values.transport(&key, true, 3).unwrap() else {
            panic!("the only inhabited payload is an integer");
        };
        assert!(inner.valid([0, 42]));
        assert!(!inner.valid([1, 0]));
    }

    #[test]
    fn recursion_and_cardinality_overflow_preserve_field_identity() {
        let root = DefinitionId::root(ModuleIdentity::single_file("recursive.kgr")).unwrap();
        let mut node = layout(&root, "Node", vec![vec![], vec![]]);
        let ty = node.application();
        node.variants[0].payload.push(ty.clone());
        let wide = Ty::tuple(vec![Ty::builtin(BuiltinType::U64); 2]);
        let values = Applications::derive(
            [ty.clone()].into_iter(),
            |_| None,
            |key| (key == &ty).then_some(&node),
            [&wide].into_iter(),
            &CancellationToken::default(),
        )
        .unwrap();
        let back = values.get(&ty).unwrap().project(0, 0).unwrap();
        assert_eq!(back.kind, Kind::Indirect);
        assert_eq!(back.ty, ty);
        assert_eq!(back.demand.roots, 1);
        assert_eq!(States::scalar(BuiltinType::U64), States::Exact(1 << 64));
        assert_eq!(values.get(&wide).unwrap().states, States::TooLarge);
        assert_eq!(values.transport(&wide, true, 2).unwrap().width(), 2);
    }
}
