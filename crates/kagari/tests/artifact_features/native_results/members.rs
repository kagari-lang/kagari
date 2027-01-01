//! Prepared opaque Native members reuse exact rooted CallNative witnesses.

use crate::patch::replacement;
use std::slice;

use kagari::engine::source::export;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::CompactArtifact, program::contract::ExportTarget, verify::VerifiedCompactProgram,
};
use kagari_exec::declarations::{executable::ExecutableModule, reference::ReferenceAccess};
use kagari_runtime::{
    compact::{
        CompactProviders, Engine, HostPackage, LinkError, Managed, ManagedOutput, ManagedType,
        MutableReceiver, NativeCtx, NativeEnumVariant, NativeFault, NativeFn, NativeLinkFault,
        NativeLoanFn, NativeMemberBindError,
        NativeMemberSelector::{Declaration, Name},
        NativeNominalSchema, NativeRef, NativeRoot, NativeStorageFault, NativeTarget, Parameter,
        RuntimeLimits, SharedReceiver, StringRoot, typed,
    },
    native_data,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use super::{authored_client, child, native, storage};

const CLIENT: &str = "native-methods-client";
const PROVIDER: &str = include_str!("../../fixtures/embedding/native-results/members-provider.kgr");
const SOURCE: &str = include_str!("../../fixtures/embedding/native-results/members-client.kgr");

native_data! { struct Player { hp: i32 } }

impl ManagedType for Player {
    const TARGET: NativeTarget = NativeTarget::new("example", &["methods"], "Player");
}

native_data! { struct Other {} }

impl ManagedType for Other {
    const TARGET: NativeTarget = NativeTarget::new("example", &["methods"], "Other");
}

native_data! { struct WrongPlayer {} }

impl ManagedType for WrongPlayer {
    const TARGET: NativeTarget = Player::TARGET;
}

struct Ordering;

impl NativeNominalSchema for Ordering {
    const PACKAGE: &'static str = "kagari-core";
    const MODULE: &'static [&'static str] = &["cmp"];
    const NAME: &'static str = "Ordering";
}

struct New;

impl NativeFn for New {
    type Args = (i32,);
    type Output = ManagedOutput<Player>;

    fn call(cx: &mut NativeCtx<'_, '_>, (hp,): (i32,)) -> Result<Self::Output, NativeFault> {
        // Exercise the same layout from a script frame and frame-free Rust entry.
        drop(
            cx.construct_enum::<Ordering, (), 0>(&NativeEnumVariant::new::<Ordering>("Equal"), [])?,
        );
        cx.alloc_payload(Player { hp })
    }
}

struct Damage;

impl NativeLoanFn for Damage {
    type Receiver = MutableReceiver<Player>;
    type Args = (i32,);
    type Output = i32;

    fn call(
        cancel: &CancellationToken,
        player: &mut Player,
        (amount,): (i32,),
    ) -> Result<i32, NativeFault> {
        cancel
            .check()
            .map_err(|_| NativeFault::Failed("cancelled before damage"))?;
        player.hp -= amount;
        Ok(player.hp)
    }
}

struct Echo;

impl NativeFn for Echo {
    type Args = (Managed<Player>, i32);
    type Output = i32;

    fn call<'call>(
        _: &mut NativeCtx<'call, '_>,
        (_, value): (NativeRef<'call, Managed<Player>>, i32),
    ) -> Result<i32, NativeFault> {
        Ok(value)
    }
}

struct Inspect;

impl NativeLoanFn for Inspect {
    type Receiver = SharedReceiver<Player>;
    type Args = ();
    type Output = String;

    fn call(_: &CancellationToken, player: &Player, (): ()) -> Result<String, NativeFault> {
        Ok(format!("hp={}", player.hp))
    }
}

struct Describe;

impl NativeLoanFn for Describe {
    type Receiver = SharedReceiver<Player>;
    type Args = ();
    type Output = String;

    fn call(_: &CancellationToken, player: &Player, (): ()) -> Result<String, NativeFault> {
        Ok(format!("trait hp={}", player.hp))
    }
}

struct Provider {
    evidence: ExecutableModule,
    damage: DefinitionId,
}

fn provider() -> Provider {
    let identity = ModuleIdentity::new("example", ["methods"]).unwrap();
    let root = DefinitionId::root(identity.clone()).unwrap();
    let describe_impl = child(&root, DefinitionKind::Impl, "");
    let inherent = root.child(DefinitionKind::Impl, "", 1).unwrap();
    let new = child(&inherent, DefinitionKind::Method, "new");
    let damage = child(&inherent, DefinitionKind::Method, "damage");
    let echo = child(&inherent, DefinitionKind::Method, "echo");
    let inspect = child(&inherent, DefinitionKind::Method, "inspect");
    let describe = child(&describe_impl, DefinitionKind::Method, "describe");
    let player_type = NativeRoot::<Player>::ty();
    let scalar = Ty::builtin(BuiltinType::I32);
    let string = Ty::builtin(BuiltinType::String);
    let loan = |id, access, arguments: Vec<(&str, Ty)>, result| {
        let receiver = ("self", player_type.clone());
        let mut member = native(
            id,
            std::iter::once(receiver).chain(arguments).collect(),
            result,
            None,
        );
        member.function.method_policy.receiver_access = Some(access);
        member
    };

    let evidence = ExecutableModule {
        identity,
        native_declarations: vec![
            native(new, vec![("hp", scalar.clone())], player_type.clone(), None),
            loan(
                damage.clone(),
                ReferenceAccess::Mutable,
                vec![("amount", scalar.clone())],
                scalar.clone(),
            ),
            native(
                echo,
                vec![("self", player_type.clone()), ("value", scalar.clone())],
                scalar,
                None,
            ),
            loan(inspect, ReferenceAccess::Shared, vec![], string.clone()),
            loan(describe, ReferenceAccess::Shared, vec![], string),
        ],
        native_storage: vec![storage(&root, "Player"), storage(&root, "Other")],
        host_schemas: vec![],
        host_fields: vec![],
    };
    Provider { evidence, damage }
}

fn engine(provider: &ExecutableModule, cancel: &CancellationToken) -> Engine {
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        slice::from_ref(provider),
        cancel,
        |host| {
            host.bind_native_storage::<Player>(&provider.native_storage[0].declaration)?;
            host.bind_native_storage::<Other>(&provider.native_storage[1].declaration)?;
            let declarations = &provider.native_declarations;
            host.bind_native(&declarations[0].declaration, typed::<New>())?;
            host.bind_native_loan::<Damage>(&declarations[1].declaration)?;
            host.bind_native(&declarations[2].declaration, typed::<Echo>())?;
            host.bind_native_loan::<Inspect>(&declarations[3].declaration)?;
            host.bind_native_loan::<Describe>(&declarations[4].declaration)
        },
    )
    .unwrap();
    engine
}

fn artifact(
    source: &str,
    provider: &ExecutableModule,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let (_, checked) = authored_client(CLIENT, source, PROVIDER, provider.clone(), cancel).unwrap();
    let bytes = export(&checked, Default::default())
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    decode(&bytes, cancel)
}

fn decode(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let decoded = CompactArtifact::from_bytes(bytes, cancel).unwrap();
    assert!(decoded.source_package().is_none());
    decoded.into_parts().0
}

#[test]
fn closed_native_members_retain_prepared_calls_across_publication() {
    let cancel = CancellationToken::default();
    let Provider { evidence, damage } = provider();
    let client = ModuleIdentity::root(CLIENT);
    let original = artifact(SOURCE, &evidence, &cancel);
    let original_root = original.program().root.index();
    let echo_import = original.program().modules[original_root]
        .native_imports
        .iter()
        .find(|import| import.instance.declaration.name() == Some("echo"))
        .unwrap()
        .clone();
    let member = original
        .program()
        .modules
        .iter()
        .flat_map(|m| &m.exports)
        .find(|e| e.name == "echo" && matches!(e.target, ExportTarget::Member { .. }))
        .unwrap()
        .clone();
    let engine = engine(&evidence, &cancel);
    // The same ABI can describe a free first argument or an implicit
    // receiver. Only the installed declaration knows which was selected.
    let mut altered = original.program().clone();
    let export = altered
        .modules
        .iter_mut()
        .flat_map(|m| &mut m.exports)
        .find(|e| **e == member)
        .unwrap();
    let ExportTarget::Member { has_receiver, .. } = &mut export.target else {
        unreachable!()
    };
    assert!(*has_receiver);
    *has_receiver = false;
    let altered = VerifiedCompactProgram::new(altered, &cancel).unwrap();
    assert!(matches!(
        engine.link(altered, &cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch })
            if declaration == echo_import.instance.declaration
    ));
    let echo_site = original
        .program()
        .functions
        .iter()
        .position(|body| {
            body.identity.module() == &client && body.identity.declaration.name() == Some("echo")
        })
        .unwrap();
    let mut import_only = original.program().clone();
    let (introduce, writers) = replacement(original.program(), echo_site, &cancel);
    let program = engine.link(original, &cancel).unwrap().into_shared();
    let construct = program
        .bind_native_associated_function::<Player, (i32,), NativeRoot<Player>>(
            &client,
            Name("new"),
            &[],
        )
        .unwrap();
    let by_declaration = program
        .bind_native_method::<Player, (i32,), i32>(&client, Declaration(&damage), &[])
        .unwrap();
    let by_name = program
        .bind_native_method::<Player, (i32,), i32>(&client, Name("damage"), &[])
        .unwrap();
    assert!(echo_import.instance.arguments.is_empty());
    let echo = program
        .bind_native_method::<Player, (i32,), i32>(&client, Name("echo"), &[])
        .unwrap();
    let inspect = program
        .bind_native_method::<Player, (), StringRoot>(&client, Name("inspect"), &[])
        .unwrap();
    let hit = program
        .bind::<(NativeRoot<Player>, i32), i32>("hit")
        .unwrap();
    let describe = program
        .bind::<(NativeRoot<Player>,), StringRoot>("describe")
        .unwrap();
    let ordinary = program.bind::<(), StringRoot>("ordinary").unwrap();

    assert!(matches!(
        program.bind_native_method::<Player, (bool,), i32>(&client, Name("damage"), &[]),
        Err(NativeMemberBindError::Signature)
    ));
    assert!(matches!(
        program.bind_native_method::<Player, (i32,), i32>(&client, Name("new"), &[]),
        Err(NativeMemberBindError::ReceiverKind)
    ));
    assert!(matches!(
        program.bind_native_associated_function::<Player, (NativeRoot<Player>, i32), i32>(
            &client,
            Name("damage"),
            &[]
        ),
        Err(NativeMemberBindError::ReceiverKind)
    ));
    assert!(matches!(
        program.bind_native_method::<Player, (i32,), i32>(&evidence.identity, Name("damage"), &[]),
        Err(NativeMemberBindError::Missing)
    ));
    assert!(matches!(
        program.bind_native_method::<Player, (i32,), i32>(
            &client,
            Name("echo"),
            &[Ty::builtin(BuiltinType::I32)]
        ),
        Err(NativeMemberBindError::Missing)
    ));
    assert!(matches!(
        program.bind_native_method::<WrongPlayer, (i32,), i32>(&client, Name("damage"), &[]),
        Err(NativeMemberBindError::Storage(NativeStorageFault::Mismatch))
    ));

    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 32 * 1024,
        ..Default::default()
    });
    let make = program.bind::<(), NativeRoot<Player>>("make").unwrap();
    let scripted = actor.call_with_cancel(make, (), &cancel).unwrap();
    assert_eq!(actor.read_native(&scripted, |state| state.hp).unwrap(), 100);
    drop(scripted);
    let player = actor
        .call_native_associated(&construct, (100,), &cancel)
        .unwrap();
    assert_eq!(
        actor.call_with_cancel(hit, (&player, 5), &cancel).unwrap(),
        95
    );
    assert_eq!(
        actor
            .call_native_method(&player, &by_declaration, (10,), &cancel)
            .unwrap(),
        85
    );
    let scratch = " ".repeat(20 * 1024);
    for _ in 0..3 {
        drop(actor.root_string_with_cancel(&scratch, &cancel).unwrap());
    }
    assert_eq!(
        actor
            .call_native_method(&player, &by_name, (15,), &cancel)
            .unwrap(),
        70
    );
    assert_eq!(
        actor
            .call_native_method(&player, &echo, (42,), &cancel)
            .unwrap(),
        42
    );

    // Import coverage and public member lookup are separate requirements.
    let source = SOURCE.replace("player.echo(7)", "7");
    let candidate = artifact(&source, &evidence, &cancel);
    let code = candidate.program();
    let index = code
        .functions
        .iter()
        .position(|f| {
            f.identity.module() == &client && f.identity.declaration.name() == Some("echo")
        })
        .unwrap();
    let (patch, owners) = replacement(code, index, &cancel);
    // Preserve the original public export and exact import. Remove only
    // the script witness, so a missing export cannot mask a bad binding.
    let mut no_call = code.functions[index].clone();
    assert_eq!(no_call.identity, import_only.functions[echo_site].identity);
    no_call.debug = Default::default();
    import_only.functions[echo_site] = no_call;
    let verified = VerifiedCompactProgram::new(import_only, &cancel).unwrap();
    let bytes = CompactArtifact::from_verified(verified, &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let new_lineage = engine.link(decode(&bytes, &cancel), &cancel).unwrap();
    assert!(matches!(
        new_lineage.bind_native_method::<Player, (i32,), i32>(&client, Name("echo"), &[]),
        Err(NativeMemberBindError::Missing)
    ));
    // An import alone has no direct-call witness. The draft owns the
    // first such site until publication, independently of the other lineage.
    let new_lineage = new_lineage.into_shared();
    let patch_bytes = introduce
        .encode(new_lineage.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    let draft = new_lineage
        .patch_base()
        .prepare_bytes(&patch_bytes, &writers, &cancel)
        .unwrap();
    assert!(matches!(
        new_lineage.bind_native_method::<Player, (i32,), i32>(&client, Name("echo"), &[]),
        Err(NativeMemberBindError::Missing)
    ));
    new_lineage.publish(draft).unwrap();
    let added = new_lineage
        .bind_native_method::<Player, (i32,), i32>(&client, Name("echo"), &[])
        .unwrap();
    let mut fresh = new_lineage.runtime(Default::default());
    let create = new_lineage.bind::<(), NativeRoot<Player>>("make").unwrap();
    let other = fresh.call_with_cancel(create, (), &cancel).unwrap();
    assert_eq!(
        fresh
            .call_native_method(&other, &added, (23,), &cancel)
            .unwrap(),
        23
    );

    // The patch omits both records. The original import and public lookup survive.
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    let update = program
        .patch_base()
        .prepare_bytes(&bytes, &owners, &cancel)
        .unwrap();
    program.publish(update).unwrap();
    program
        .bind_native_method::<Player, (i32,), i32>(&client, Name("echo"), &[])
        .unwrap();
    let current = program
        .bind_native_method::<Player, (i32,), i32>(&client, Name("damage"), &[])
        .unwrap();
    assert_eq!(
        actor
            .call_native_method(&player, &current, (1,), &cancel)
            .unwrap(),
        69
    );
    assert_eq!(
        actor
            .call_native_method(&player, &by_declaration, (1,), &cancel)
            .unwrap(),
        68
    );
    assert_eq!(
        actor
            .call_native_method(&player, &echo, (42,), &cancel)
            .unwrap(),
        42
    );
    let held_echo = program
        .bind_native_method::<Player, (i32,), i32>(&client, Name("echo"), &[])
        .unwrap();
    assert_eq!(
        actor
            .call_native_method(&player, &held_echo, (7,), &cancel)
            .unwrap(),
        7
    );

    let mut sibling = program.runtime(Default::default());
    let error = sibling
        .call_native_method(&player, &by_name, (1,), &cancel)
        .unwrap_err();
    assert!(
        error.to_string().contains("root owned by this heap"),
        "{error}"
    );
    assert!(
        new_lineage
            .runtime(Default::default())
            .call_native_method(&player, &by_name, (1,), &cancel)
            .is_err()
    );
    assert_eq!(actor.read_native(&player, |state| state.hp).unwrap(), 68);
    let text = actor
        .call_native_method(&player, &inspect, (), &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&text).unwrap(), "hp=68");
    let text = actor
        .call_with_cancel(describe, (&player,), &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&text).unwrap(), "trait hp=68");
    let text = actor.call_with_cancel(ordinary, (), &cancel).unwrap();
    assert_eq!(actor.borrow(&text).unwrap(), "script");
}
