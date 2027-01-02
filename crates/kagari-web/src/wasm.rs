//! A publication shares immutable modules. Each actor links them to a
//! separate table at an outer turn boundary and owns its physical slots.
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{native::jit::project_image, verify::VerifiedCompactProgram};
use kagari_codegen_wasm::{Image, emit_banked};
use kagari_runtime::compact::{Runtime, SharedProgram};
use std::{any::Any, cell::RefCell, collections::BTreeMap, rc::Rc, sync::Weak};
use wasm_bindgen::{JsValue, exports, memory, prelude::wasm_bindgen};
use wasmparser::{Parser, Payload, Validator};

#[wasm_bindgen(module = "/src/dispatch.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = createActor)]
    fn create(memory: JsValue, exports: JsValue) -> Result<u32, JsValue>;

    #[wasm_bindgen(js_name = releaseActor)]
    fn release(actor: u32);

    #[wasm_bindgen(catch, js_name = compileModule)]
    fn compile(bytes: &[u8]) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = linkImage)]
    fn link(actor: u32, image: u64, module: &JsValue, wires: &[u32]) -> Result<(), JsValue>;

    #[cfg(feature = "cancellation")]
    #[wasm_bindgen(js_name = setSignal)]
    fn set_signal(actor: u32, buffer: JsValue) -> bool;

    #[cfg(feature = "cancellation")]
    fn sample(actor: u32) -> bool;

    fn retire(actor: u32, image: u64, wire: u32);

    #[wasm_bindgen(js_name = selectSlot)]
    fn select(actor: u32, image: u64, wire: u32) -> u32;

    #[wasm_bindgen(js_name = invokeSlot)]
    fn invoke(actor: u32, slot: u32, ctx: u32, window: u32, out: u32) -> i32;
}

fn module(image: Option<Image>) -> JsValue {
    let Some(image) = image else {
        return JsValue::NULL;
    };
    if Validator::new().validate_all(&image.bytes).is_err()
        || Parser::new(0).parse_all(&image.bytes).any(|section| {
            matches!(
                section,
                Err(_)
                    | Ok(Payload::StartSection { .. }
                        | Payload::DataSection(_)
                        | Payload::ElementSection(_))
            )
        })
    {
        return JsValue::NULL;
    }
    compile(&image.bytes).unwrap_or(JsValue::NULL)
}

type Leases = Vec<(u32, Weak<dyn Any>)>;

struct Generation {
    image: u64,
    module: JsValue,
    leases: Leases,
}

struct Lineage {
    owner: ModuleIdentity,
    program: SharedProgram,
    generations: RefCell<Vec<Generation>>,
}

pub(crate) struct Actor {
    id: u32,
    lineage: Rc<Lineage>,
    linked: Vec<(u64, Leases)>,
    seen: Option<u64>,
    fixed: bool,
}

pub(crate) fn prepare(product: &VerifiedCompactProgram) -> (ModuleIdentity, JsValue) {
    let cancel = CancellationToken::default();
    let owner = product.program().modules[product.program().root.index()]
        .identity
        .clone();
    let image = project_image(product, &cancel)
        .ok()
        .and_then(|b| emit_banked(&b, &cancel).ok());
    (owner, module(image))
}

impl Actor {
    pub(crate) fn new(
        program: SharedProgram,
        runtime: &mut Runtime,
        (owner, module): (ModuleIdentity, JsValue),
    ) -> Option<Self> {
        let lineage = Rc::new(Lineage {
            owner,
            program,
            generations: RefCell::default(),
        });
        let (mut actor, image) = Self::attach(lineage, runtime, false)?;
        actor.lineage.generations.borrow_mut().push(Generation {
            image,
            module,
            leases: runtime
                .wasm_units()
                .map(|(_, wire, lease)| (wire, lease))
                .collect(),
        });
        actor.sync();
        Some(actor)
    }

    fn attach(lineage: Rc<Lineage>, runtime: &mut Runtime, fixed: bool) -> Option<(Self, u64)> {
        let id = create(memory(), exports()).ok()?;
        // SAFETY: modules come exclusively from the sealed product and
        // verified successor bodies. Slot rows belong to this actor.
        let image = unsafe { runtime.install_wasm(id, u32::MAX, select, invoke) };
        Some((
            Self {
                id,
                lineage,
                linked: vec![],
                seen: None,
                fixed,
            },
            image,
        ))
    }

    pub(crate) fn fork(&self, fixed: bool) -> Option<(Runtime, Self)> {
        let program = &self.lineage.program;
        let mut vm = if fixed {
            program.fixed_runtime(Default::default())
        } else {
            program.runtime(Default::default())
        };
        let (mut actor, image) = Self::attach(self.lineage.clone(), &mut vm, fixed)?;
        // A fresh actor has no retained closures or suspended turns. Link
        // only its own active directory, including inherited definitions.
        let mut active = BTreeMap::<u64, Leases>::new();
        for (owner, wire, lease) in vm.wasm_units() {
            active.entry(owner).or_default().push((wire, lease));
        }
        for generation in self.lineage.generations.borrow().iter() {
            if let Some(rows) = active.remove(&generation.image) {
                actor.link(generation, rows);
            }
        }
        actor.seen = Some(image);
        Some((vm, actor))
    }

    pub(crate) fn patch(&mut self, bytes: &[u8], jit: bool) -> Result<(), String> {
        if self.fixed {
            return Err("fixed actor".into());
        }
        let cancel = CancellationToken::default();
        let program = &self.lineage.program;
        let (update, bodies) = program
            .patch_base()
            .prepare_wasm(bytes, self.lineage.owner.clone(), jit, &cancel)
            .map_err(|e| e.to_string())?;
        let (image, leases) = update.wasm_units();
        let candidate = module(if bodies.is_empty() {
            None
        } else {
            emit_banked(&bodies, &cancel).ok()
        });
        program.publish(update).map_err(|e| e.to_string())?;
        self.lineage.generations.borrow_mut().push(Generation {
            image,
            module: candidate,
            leases,
        });
        self.sync();
        Ok(())
    }

    #[cfg(feature = "cancellation")]
    pub(crate) fn signal(&self, runtime: &mut Runtime, buffer: JsValue) -> bool {
        if !set_signal(self.id, buffer) {
            return false;
        }
        runtime.wasm_signal(sample);
        true
    }

    pub(crate) fn slots(&self) -> usize {
        self.linked.iter().map(|(_, rows)| rows.len()).sum()
    }

    fn link(&mut self, generation: &Generation, rows: Leases) {
        let wires: Vec<_> = rows.iter().map(|r| r.0).collect();
        let image = generation.image;
        if !rows.is_empty() && link(self.id, image, &generation.module, &wires).is_ok() {
            self.linked.push((image, rows));
        }
    }

    pub(crate) fn sync(&mut self) {
        let lineage = self.lineage.clone();
        let mut generations = lineage.generations.borrow_mut();
        if !self.fixed || self.seen.is_none() {
            for generation in generations.iter() {
                let image = generation.image;
                if self.seen.is_some_and(|last| image <= last) {
                    continue;
                }
                self.seen = Some(image);
                let rows: Vec<_> = generation
                    .leases
                    .iter()
                    .filter(|(_, weak)| weak.strong_count() > 0)
                    .cloned()
                    .collect();
                self.link(generation, rows);
            }
        }
        // A current publication owns all its supplied units.
        let current = generations.last().map(|g| g.image);
        if self.fixed
            || (generations.len() == 1
                && self.linked.len() == 1
                && self.linked.first().map(|row| row.0) == current)
        {
            return;
        }
        self.linked.retain_mut(|(image, rows)| {
            if Some(*image) == current {
                return true;
            }
            rows.retain(|(wire, lease)| {
                if lease.strong_count() == 0 {
                    retire(self.id, *image, *wire);
                    false
                } else {
                    true
                }
            });
            !rows.is_empty()
        });
        generations.retain_mut(|generation| {
            if Some(generation.image) == current {
                return true;
            }
            generation
                .leases
                .retain(|(_, lease)| lease.strong_count() > 0);
            !generation.leases.is_empty()
        });
    }
}

impl Drop for Actor {
    fn drop(&mut self) {
        release(self.id);
    }
}
