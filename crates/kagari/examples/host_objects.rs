//! Keep script-owned objects and executable bindings across a publication.
//! Bind Player inherent methods directly and use typed roots for arguments,
//! results and reflection, including direct calls through boxed Reader values.
//! Run with `cargo run -p kagari --example host_objects --features stdlib`.
use kagari::engine::{
    core_engine,
    source::{ArtifactOptions, SourceSession},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit::{emit_patch, emit_with_level},
    source::{
        admission::CheckedCompilation,
        program::{lower_changes, lower_program},
    },
};
use kagari_derive::KagariValue;
use kagari_runtime::compact::{
    DriveStatus, NamedRecord, Parameter, RecordSchema, ReflectionAccessError, Runtime,
    RuntimeLimits, StructField, Task, ValueRoot,
};
use kagari_source::source::SourceFile;
use std::collections::HashSet;

const PACKAGE: &str = "host-objects";
const SOURCE: &str = include_str!("host_objects/player.kgr");
const RELOADED: &str = include_str!("host_objects/player-reloaded.kgr");

#[derive(KagariValue)]
#[kagari(name = "Player")]
struct PlayerFields {
    hp: i32,
}

struct PlayerSchema;

impl RecordSchema for PlayerSchema {
    fn declaration() -> DefinitionId {
        let module = ModuleIdentity::new(PACKAGE, ["players"]).unwrap();
        DefinitionId::root(module)
            .and_then(|root| root.child(DefinitionKind::Struct, "Player", 0))
            .unwrap()
    }
}

type Player = ValueRoot<NamedRecord<PlayerSchema, PlayerFields>>;

fn decode(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let artifact = CompactArtifact::from_bytes(bytes, cancel).unwrap();
    assert!(artifact.source_package().is_none());
    artifact.into_parts().0
}

fn finish(actor: &mut Runtime, task: Task<Player>) -> Player {
    // These tasks only run script and have no pending host operation. Driving
    // the actor completes their ready work before the outcome is read.
    actor.drive_ready().unwrap();
    task.outcome().unwrap().result().unwrap()
}

fn main() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let uri = "memory://host-objects/player.kgr";
    session
        .bind_module(uri, ModuleIdentity::root(PACKAGE))
        .unwrap();
    let original = session
        .compile_source(SourceFile::new(uri, SOURCE))
        .unwrap();
    // Keep the checked predecessor at the producer. The installation gets
    // only the initial binary and later a separately encoded patch.
    let options = ArtifactOptions::default().lowering;
    let input = CheckedCompilation::from_program(original.program(), &cancel).unwrap();
    let baseline = input.baseline(&cancel).unwrap();
    let mir = lower_program(&input, &options).unwrap();
    let draft = emit_with_level(&mir, options.optimization.level, &cancel).unwrap();
    let product = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let first = CompactArtifact::from_verified(product, &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let program = core_engine(&cancel)
        .unwrap()
        .link(decode(&first, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 256 * 1024,
        ..Default::default()
    });

    let path = |member| format!("api::users::{member}");
    let avatar = path("Avatar");
    let expected = program.public_type(&avatar, &[]).unwrap().ty;
    assert_eq!(expected, Player::ty());
    let root_score = program.bind::<(), i32>("score").unwrap();
    let score = program.bind::<(), i32>(&path("score")).unwrap();
    let selected = program.bind::<(), i32>(&path("selected")).unwrap();
    assert_eq!(actor.call_with_cancel(root_score, (), &cancel).unwrap(), -1);
    assert_eq!(actor.call_with_cancel(score, (), &cancel).unwrap(), 100);
    assert_eq!(actor.call_with_cancel(selected, (), &cancel).unwrap(), 100);
    let new = program
        .bind_associated_function::<(), Player>(&avatar, &[], "new", &[])
        .unwrap();
    let make = program.bind_async::<(), Player>(&path("make")).unwrap();
    let damage = program
        .bind_method::<(i32,), i32>(&avatar, &[], "damage", &[])
        .unwrap();
    let heal = program
        .bind_async_method::<(i32,), Player>(&avatar, &[], "heal", &[])
        .unwrap();
    let fresh = program
        .bind_async_associated_function::<(), Player>(&avatar, &[], "fresh", &[])
        .unwrap();
    let roundtrip = program
        .bind::<(Player,), Player>(&path("roundtrip"))
        .unwrap();
    let reflect = program
        .bind_struct_as::<(Player,)>(&path("roundtrip"), &avatar, &[])
        .unwrap();
    let initial_hp = program
        .bind_struct_field::<i32>(&avatar, &[], "hp")
        .unwrap();
    let hp = |actor: &mut Runtime, player: &Player, field: &StructField<i32>| {
        let root = actor
            .call_struct_with_cancel(&reflect, (player,), &cancel)
            .unwrap();
        assert_eq!(actor.reflect_type_of(&root).unwrap(), &expected);
        actor.get_with_cancel(&root, field, &cancel).unwrap()
    };
    let set_hp = |actor: &mut Runtime, player: &Player, field: &StructField<i32>, value| {
        let root = actor
            .call_struct_with_cancel(&reflect, (player,), &cancel)
            .unwrap();
        actor.set_with_cancel(&root, field, value, &cancel).unwrap();
    };

    let player = actor.call_with_cancel(new, (), &cancel).unwrap();
    let alias = actor
        .call_with_cancel(roundtrip, (&player,), &cancel)
        .unwrap();
    assert_eq!(hp(&mut actor, &player, &initial_hp), 100);
    set_hp(&mut actor, &alias, &initial_hp, 90);
    let player_receiver = actor
        .call_struct_with_cancel(&reflect, (&player,), &cancel)
        .unwrap();
    assert_eq!(
        actor
            .call_method_with_cancel(&player_receiver, &damage, (10,), &cancel)
            .unwrap(),
        80
    );
    let healed = actor
        .submit_async_method_with_cancel(&player_receiver, &heal, (5,), &cancel)
        .unwrap();
    let healed = finish(&mut actor, healed);
    assert_eq!(hp(&mut actor, &healed, &initial_hp), 85);
    let fresh_player = actor.submit_with_cancel(fresh, (), &cancel).unwrap();
    let fresh_player = finish(&mut actor, fresh_player);
    assert_eq!(hp(&mut actor, &fresh_player, &initial_hp), 100);

    let reader = program
        .bind_interface_func::<(Player,)>(&path("reader"))
        .unwrap();
    let view = actor
        .call_interface_func(&reader, (&player,), &cancel)
        .unwrap();
    let read = program
        .bind_interface_method::<(), i32>(&view, "read")
        .unwrap();
    let later = program
        .bind_async_interface_method::<(), Player>(&view, "later")
        .unwrap();
    // Both methods share one boxed view, and the Future returns the original Player.
    assert_eq!(
        actor
            .call_interface_method(&view, &read, (), &cancel)
            .unwrap(),
        85
    );
    let same = actor
        .submit_async_interface_method(&view, &later, (), &cancel)
        .unwrap();
    let same = finish(&mut actor, same);
    set_hp(&mut actor, &same, &initial_hp, 84);
    assert_eq!(hp(&mut actor, &alias, &initial_hp), 84);

    let echo = program
        .bind_async::<(Player,), Player>(&path("roundtrip_async"))
        .unwrap();
    let argument = actor.call_with_cancel(new, (), &cancel).unwrap();
    let pending = actor
        .submit_with_cancel(echo, (&argument,), &cancel)
        .unwrap();
    set_hp(&mut actor, &argument, &initial_hp, 123);
    drop(argument);
    assert!(pending.outcome().is_none());
    // The allocated total exceeds the actor's live limit. The cold task owns
    // its argument even after the Rust root drops and collections run.
    let scratch = " ".repeat(64 * 1024);
    for _ in 0..8 {
        drop(actor.root_string_with_cancel(&scratch, &cancel).unwrap());
    }

    // The offline producer owns the checked source. The host admits
    // independent bytes for the players module against this exact revision.
    let base = program.patch_base();
    let directory = base.directory().unwrap();
    let input = session
        .analyze_source(SourceFile::new(uri, RELOADED), &cancel)
        .unwrap();
    let (checked, changes) = input
        .snapshot()
        .check_update(input.root(), original.program(), &cancel)
        .unwrap();
    let compilation =
        CheckedCompilation::for_changes(&checked, &baseline, &changes, &cancel).unwrap();
    let mir = lower_changes(&compilation, &options, directory, &changes).unwrap();
    let patch = emit_patch(&mir, directory, options.optimization.level, &cancel)
        .unwrap()
        .patch;
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    let owners = HashSet::from([ModuleIdentity::new(PACKAGE, ["players"]).unwrap()]);
    let update = base.prepare_bytes(&bytes, &owners, &cancel).unwrap();
    program.publish(update).unwrap();
    // Both existing handles and new lookups keep their original target.
    assert_eq!(actor.call_with_cancel(score, (), &cancel).unwrap(), 200);
    assert_eq!(actor.call_with_cancel(selected, (), &cancel).unwrap(), 200);
    let rebound = program.bind::<(), i32>(&path("selected")).unwrap();
    assert_eq!(actor.call_with_cancel(rebound, (), &cancel).unwrap(), 200);

    assert_eq!(
        actor
            .call_interface_method(&view, &read, (), &cancel)
            .unwrap(),
        85
    );

    let old_player = finish(&mut actor, pending);
    assert_eq!(hp(&mut actor, &old_player, &initial_hp), 123);
    set_hp(&mut actor, &old_player, &initial_hp, 124);
    assert_eq!(hp(&mut actor, &old_player, &initial_hp), 124);
    let current_echo = actor
        .submit_with_cancel(echo, (&old_player,), &cancel)
        .unwrap();
    let current_echo = finish(&mut actor, current_echo);
    assert_eq!(hp(&mut actor, &current_echo, &initial_hp), 125);

    let current_hp = program
        .bind_struct_field::<i32>(&avatar, &[], "hp")
        .unwrap();
    let current = program.bind_async::<(), Player>(&path("make")).unwrap();
    let new_player = actor.submit_with_cancel(current, (), &cancel).unwrap();
    let new_player = finish(&mut actor, new_player);
    assert_eq!(hp(&mut actor, &new_player, &current_hp), 200);
    let retained_player = actor.submit_with_cancel(make, (), &cancel).unwrap();
    let retained_player = finish(&mut actor, retained_player);
    assert_eq!(hp(&mut actor, &retained_player, &current_hp), 200);
    let constructed = actor.call_with_cancel(new, (), &cancel).unwrap();
    assert_eq!(hp(&mut actor, &constructed, &current_hp), 200);
    assert_eq!(
        actor
            .call_method_with_cancel(&player_receiver, &damage, (3,), &cancel)
            .unwrap(),
        80
    );

    let reflected = actor
        .call_struct_with_cancel(&reflect, (&new_player,), &cancel)
        .unwrap();
    assert!(matches!(
        actor.set_with_cancel(&reflected, &initial_hp, 0, &cancel),
        Err(ReflectionAccessError::Generation)
    ));
    assert_eq!(hp(&mut actor, &new_player, &current_hp), 200);
    let healed_new = actor
        .submit_async_method_with_cancel(&reflected, &heal, (1,), &cancel)
        .unwrap();
    let healed_new = finish(&mut actor, healed_new);
    assert_eq!(hp(&mut actor, &healed_new, &current_hp), 201);
    set_hp(&mut actor, &new_player, &current_hp, 99);
    assert_eq!(hp(&mut actor, &healed_new, &current_hp), 99);
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);

    println!("Retained Player and Reader roots across a Compact publication.");
}
