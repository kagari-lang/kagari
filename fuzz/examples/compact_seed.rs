use std::{env, fs, io, path::PathBuf, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{verify::VerifiedCompactProgram, wire};
use kagari_compiler::{
    bytecode::compact_emit::emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_syntax_fuzz::compact::{MAX_INPUT_BYTES, check_input};

const SOURCE: &str = include_str!("../../crates/kagari-compiler/tests/fixtures/compact-scalar.kgr");

fn seed() -> Vec<u8> {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new("compact.kgr", SOURCE));
    let root = file.id();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), &cancel)
        .expect("create seed snapshot");
    let checked = snapshot.check_program(root, &cancel).expect("check seed");
    let input = CheckedCompilation::from_program(&checked, &cancel).expect("admit checked seed");
    let mir =
        lower_program_with_demands(&input, &Default::default(), None).expect("lower seed to MIR");
    let compact = emit(&mir, &cancel).expect("emit compact seed");
    wire::encode(&compact, &cancel).expect("encode compact seed")
}

fn replay(bytes: &[u8]) -> Vec<u8> {
    let cancel = CancellationToken::default();
    let decoded = wire::decode(bytes, &cancel).expect("decode the exact encoded seed");
    let verified = VerifiedCompactProgram::new(decoded, &cancel).expect("admit the exact seed");
    let functions = &verified.program().functions;
    assert!(functions.iter().any(|function| !function.words.is_empty()));

    let mut structured = Vec::from([0; 8]);
    assert!(bytes.len() + structured.len() <= MAX_INPUT_BYTES);
    structured.extend_from_slice(bytes);
    for raw in [
        b"".as_slice(),
        &bytes[..bytes.len() / 2],
        &bytes[..bytes.len() - 1],
        bytes,
    ] {
        check_input(raw);
    }
    check_input(&structured);
    for (function, body) in functions.iter().enumerate() {
        structured[..2].copy_from_slice(&u16::try_from(function).unwrap().to_le_bytes());
        for word in 0..body.words.len() {
            structured[2..4].copy_from_slice(&u16::try_from(word).unwrap().to_le_bytes());
            for mask in [1_u32, 1 << 8, 1 << 16, 1 << 24, u32::MAX] {
                structured[4..8].copy_from_slice(&mask.to_le_bytes());
                check_input(&structured);
            }
        }
    }
    structured[..8].fill(0);
    structured
}

fn main() -> io::Result<()> {
    let bytes = seed();
    let structured = replay(&bytes);
    if let Some(directory) = env::args_os().nth(1).map(PathBuf::from) {
        fs::create_dir_all(&directory)?;
        fs::write(directory.join("scalar.kbc"), bytes)?;
        fs::write(directory.join("scalar-word"), structured)?;
    }
    Ok(())
}
