//! The same actor memory contract is exercised by synthetic CFGs and
//! independently decoded products in the SDK oracle package.
use kagari_exec::abi::wasm::Context;
use kagari_exec::protocol_exec::hashing::{self, Part};
use std::mem::offset_of;
use wasmparser::{Validator, WasmFeatures};
use wasmtime::{
    Config, Engine, Instance, Linker, Memory, MemoryType, Module, Ref, RefType, Store, Table,
    TableType,
};

const CTX: usize = 32;
const ARGS: usize = 256;
const OUT: usize = 128;
const FLAG: usize = 96;

pub struct Actor {
    store: Store<()>,
    instance: Instance,
    memory: Memory,
}

#[derive(Debug, PartialEq)]
pub struct Reply {
    pub status: i32,
    pub words: [u64; 4],
    pub pc: u32,
    pub origin: u64,
}

impl Actor {
    pub fn new(bytes: &[u8]) -> Self {
        let baseline = WasmFeatures::WASM1
            | WasmFeatures::SIGN_EXTENSION
            | WasmFeatures::SATURATING_FLOAT_TO_INT
            | WasmFeatures::MULTI_VALUE
            | WasmFeatures::BULK_MEMORY;
        Validator::new_with_features(baseline)
            .validate_all(bytes)
            .unwrap();
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).unwrap();
        let module = Module::new(&engine, bytes).unwrap();
        let mut store = Store::new(&engine, ());
        let mut linker = Linker::new(&engine);
        let memory = Memory::new(&mut store, MemoryType::new(1, None).unwrap()).unwrap();
        let table = Table::new(
            &mut store,
            TableType::new(RefType::FUNCREF, 0, None).unwrap(),
            Ref::Func(None),
        )
        .unwrap();
        linker.define(&store, "kagari", "memory", memory).unwrap();
        linker.define(&store, "kagari", "dispatch", table).unwrap();
        linker
            .func_wrap("kagari", "kagari_f32_rem", |a: f32, b: f32| a % b)
            .unwrap();
        linker
            .func_wrap("kagari", "kagari_f64_rem", |a: f64, b: f64| a % b)
            .unwrap();
        linker
            .func_wrap("kagari", "kagari_hash_scalar", |tag: u64, bits: u64| {
                hashing::single(match tag {
                    0 => Part::Unit,
                    1 => Part::Bool(bits != 0),
                    2 => Part::I32(bits as i32),
                    3 => Part::I64(bits as i64),
                    4 => Part::U64(bits),
                    _ => panic!("invalid hash tag"),
                })
            })
            .unwrap();
        let instance = linker.instantiate(&mut store, &module).unwrap();
        Self {
            store,
            instance,
            memory,
        }
    }

    pub fn call(&mut self, name: &str, args: &[u64], limit: u32, cancelled: bool) -> Reply {
        let f = self
            .instance
            .get_typed_func::<(i32, i32, i32), i32>(&mut self.store, name)
            .unwrap();
        self.store.set_fuel(1_000_000).unwrap();
        let data = self.memory.data_mut(&mut self.store);
        data[OUT..OUT + 32].fill(255);
        data[FLAG] = cancelled as u8;
        for (offset, value) in [
            (offset_of!(Context, depth), 1),
            (offset_of!(Context, limit), limit),
            (offset_of!(Context, cancel), FLAG as u32),
            (offset_of!(Context, return_pc), u32::MAX),
        ] {
            let p = CTX + offset;
            data[p..p + 4].copy_from_slice(&value.to_le_bytes());
        }
        let origin = CTX + offset_of!(Context, origin);
        data[origin..origin + 8].fill(0);
        for (dst, arg) in data[ARGS..].as_chunks_mut::<8>().0.iter_mut().zip(args) {
            dst.copy_from_slice(&arg.to_le_bytes());
        }
        let status = f
            .call(&mut self.store, (CTX as i32, ARGS as i32, OUT as i32))
            .unwrap();
        let data = self.memory.data(&self.store);
        let read = |p: usize| u64::from_le_bytes(data[p..p + 8].try_into().unwrap());
        assert_eq!(read(CTX + offset_of!(Context, depth)) as u32, 1);
        let reply = Reply {
            status,
            words: std::array::from_fn(|i| read(OUT + i * 8)),
            pc: read(CTX + offset_of!(Context, return_pc)) as u32,
            origin: read(origin),
        };
        if status != 0 {
            assert_eq!(reply.pc, u32::MAX);
            assert_eq!(reply.words, [u64::MAX; 4]);
        }
        reply
    }
}
