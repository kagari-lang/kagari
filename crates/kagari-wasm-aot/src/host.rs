//! One bounded, capability-free Store per installed actor. Only the two
//! driver calls cross the guest boundary. There is no WASI filesystem,
//! clock, process or network authority.
use crate::{Bundle, validate::HELPERS};
use kagari_base::cancellation::CancellationToken;
use std::collections::HashMap;
use wasmtime::{
    Caller, Linker, Ref, RefType, Result, Store, Table, TableType, TypedFunc, bail, ensure,
    format_err,
};

type Entry = TypedFunc<(u32, u32, u32), i32>;
type Entries = HashMap<u32, Entry>;

pub struct Actor {
    store: Option<Store<Entries>>,
    run: TypedFunc<i32, u64>,
    entry: TypedFunc<(), u64>,
    counts: TypedFunc<(), u64>,
}

impl Actor {
    /// Supply the BLAKE3 pin from the trusted publisher separately.
    pub fn load(bundle: &Bundle, trusted: [u8; 32], cancel: &CancellationToken) -> Result<Self> {
        let (m, child, guest) = bundle.verify(trusted, cancel)?;
        let engine = guest.engine();
        let mut store = Store::new(engine, Entries::new());
        let mut driver = Linker::new(engine);
        driver.func_wrap(
            "driver",
            "select",
            |caller: Caller<'_, Entries>, wire: u32| {
                if caller.data().contains_key(&wire) {
                    wire + 1
                } else {
                    0
                }
            },
        )?;
        driver.func_wrap(
            "driver",
            "enter",
            |mut caller: Caller<'_, Entries>, slot: u32, ctx: u32, args: u32, out: u32| {
                let entry = slot
                    .checked_sub(1)
                    .and_then(|wire| caller.data().get(&wire))
                    .cloned()
                    .ok_or_else(|| format_err!("unknown entry slot"))?;
                entry.call(&mut caller, (ctx, args, out))
            },
        )?;
        let rt = driver.instantiate(&mut store, &guest)?;
        let memory = rt
            .get_memory(&mut store, "memory")
            .ok_or_else(|| format_err!("missing memory"))?;
        let dispatch = Table::new(
            &mut store,
            TableType::new(RefType::FUNCREF, 0, None)?,
            Ref::Func(None),
        )?;
        let mut imports = Linker::new(engine);
        imports.define(&store, "kagari", "memory", memory)?;
        imports.define(&store, "kagari", "dispatch", dispatch)?;
        for name in HELPERS {
            let f = rt
                .get_func(&mut store, name)
                .ok_or_else(|| format_err!("missing helper"))?;
            imports.define(&store, "kagari", name, f)?;
        }
        let instance = imports.instantiate(&mut store, &child)?;
        for row in m.identity.bodies {
            let entry = instance.get_typed_func(&mut store, &format!("entry_{}", row.function))?;
            store.data_mut().insert(row.function, entry);
        }
        let size = u32::try_from(bundle.bytecode.len())?;
        let dest = rt
            .get_typed_func::<u32, u32>(&mut store, "kagari_upload")?
            .call(&mut store, size)?;
        memory.write(&mut store, dest as usize, &bundle.bytecode)?;
        let status = rt
            .get_typed_func::<u32, i32>(&mut store, "kagari_load")?
            .call(&mut store, u32::MAX)?;
        ensure!(status == 0, "guest rejected program ({status})");
        let run = rt.get_typed_func(&mut store, "kagari_run")?;
        let entry = rt.get_typed_func(&mut store, "kagari_main")?;
        let counts = rt.get_typed_func(&mut store, "kagari_counts")?;
        Ok(Self {
            store: Some(store),
            run,
            entry,
            counts,
        })
    }

    /// Invoke the verified zero-argument entry, mapping unit to zero.
    pub fn run_entry(&mut self) -> Result<i32> {
        self.invoke(None)
    }

    /// Invoke the optional public run(i32) -> i32 export.
    pub fn run(&mut self, input: i32) -> Result<i32> {
        self.invoke(Some(input))
    }

    fn invoke(&mut self, input: Option<i32>) -> Result<i32> {
        let mut store = self
            .store
            .take()
            .ok_or_else(|| format_err!("actor retired"))?;
        // A Wasmtime trap drops the whole Store, never retrying effects.
        let reply = match input {
            Some(n) => self.run.call(&mut store, n)?,
            None => self.entry.call(&mut store, ())?,
        };
        self.store = Some(store);
        ensure!(
            reply >> 32 == 0,
            "script fault {} at word {}",
            reply >> 32,
            reply as u32
        );
        Ok(reply as i32)
    }

    /// Actual compiled and interpreted entries since load.
    pub fn counts(&mut self) -> Result<(u32, u32)> {
        let mut store = self
            .store
            .take()
            .ok_or_else(|| format_err!("actor retired"))?;
        let counts = self.counts.call(&mut store, ())?;
        self.store = Some(store);
        Ok(((counts >> 32) as u32, counts as u32))
    }

    pub fn publish(&self, _patch: &[u8]) -> Result<()> {
        bail!("Static installation rejects live updates")
    }

    /// Retire the entire Store, including all imported and generated code.
    pub fn close(&mut self) {
        self.store = None;
    }
}
