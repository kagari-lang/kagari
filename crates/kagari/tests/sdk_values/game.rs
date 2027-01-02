//! Rust reserves the quote before submission and settles by order ID after disconnect.

use std::{
    collections::BTreeMap,
    fs, mem,
    path::Path,
    process,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

use crate::patch;
use kagari::{
    Error, RuntimeErrorKind,
    advanced::{CancellationToken, HostError, LinkError, SourceSession},
    engine::source::export,
    module::HostContract,
    prelude::*,
};
use kagari_analyzer::workspace::EditorWorkspace;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::NativeLinkFault;
use kagari_source::{
    presentation::{DiagnosticRecord, DiagnosticSource},
    source::SourceFile,
};

const GAME: &str = include_str!("../fixtures/sdk/values/game.kgr");
const MAIN: &str = "memory:///gameplay.kgr";

fn compiler(provider: &Engine, cancel: &CancellationToken) -> kagari::Result<SourceSession> {
    let bytes = provider.host_contract().unwrap().to_bytes(cancel)?;
    let contract = HostContract::from_bytes(&bytes, cancel)?;
    let mut session = Engine::builder().build()?.source_session(Some("/"))?;
    session.bind_host_contract("game", contract, cancel)?;
    Ok(session)
}

fn stripped(
    session: &SourceSession,
    source: &str,
    cancel: &CancellationToken,
) -> kagari::Result<Vec<u8>> {
    let checked = session.compile_source(SourceFile::new(MAIN, source))?;
    let bytes = export(&checked, Default::default())?.to_bytes(cancel)?;
    assert!(
        CompactArtifact::from_bytes(&bytes, cancel)?
            .source_package()
            .is_none()
    );
    Ok(bytes)
}

#[derive(SharedType)]
struct Skill {
    price: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, KagariValue)]
struct Order {
    id: u64,
    session: u64,
    price: i32,
}

#[derive(Debug, PartialEq, HostType)]
struct Player {
    #[kagari(readonly)]
    session: u64,
    #[kagari(readonly)]
    gold: i32,
    #[kagari(skip)]
    pending: Option<u64>,
    #[kagari(readonly)]
    unlocked: bool,
}

impl Player {
    fn new(session: u64) -> Self {
        Self {
            session,
            gold: 100,
            pending: None,
            unlocked: false,
        }
    }
}

#[derive(Default)]
struct Billing {
    decisions: BTreeMap<u64, (Order, bool)>,
    charged: i32,
}

#[derive(Debug, PartialEq)]
enum Settlement {
    Unknown,
    StaleSession,
    AlreadySettled,
    Applied,
}

impl Billing {
    fn process(&mut self, order: Order, token: &CancellationToken) -> bool {
        let (original, paid) = *self.decisions.entry(order.id).or_insert_with(|| {
            let paid = token.check().is_ok();
            if paid {
                self.charged += order.price;
            }
            (order, paid)
        });
        assert_eq!(order, original);
        paid
    }

    fn reconcile(&self, id: u64, player: &mut Player) -> Settlement {
        let Some(&(order, paid)) = self.decisions.get(&id) else {
            return Settlement::Unknown;
        };
        if order.session != player.session {
            return Settlement::StaleSession;
        }
        if player.pending != Some(id) {
            return Settlement::AlreadySettled;
        }
        player.pending = None;
        if paid {
            player.unlocked = true;
        } else {
            player.gold += order.price;
        }
        Settlement::Applied
    }
}

#[test]
fn cancelled_purchases_reconcile_original_quotes_after_slot_reuse() -> kagari::Result<()> {
    let ids = AtomicU64::new(1);
    let (send, requests) = mpsc::channel();
    let engine = Engine::builder()
        .module("game", |m| {
            m.shared_type::<Skill>()?;
            m.host_type::<Player>()?;
            m.value_type::<Order>()?;
            m.method("reserve", move |player: &mut Player, price: i32| {
                if player.pending.is_some() || price <= 0 || player.gold < price {
                    return None;
                }
                let id = ids.fetch_add(1, Ordering::Relaxed);
                player.gold -= price;
                player.pending = Some(id);
                Some(Order {
                    id,
                    session: player.session,
                    price,
                })
            })?;
            m.pending_func(
                "charge",
                move |done: Completion<bool>, token: CancellationToken, order: Order| {
                    send.send((order, token, done)).unwrap();
                    Ok(())
                },
            )
        })?
        .build()?;
    let cancel = CancellationToken::default();
    let session = compiler(&engine, &cancel)?;
    let program = engine.load_bytes(&stripped(&session, GAME, &cancel)?)?;
    let quote = program.bind_scoped::<Player, (Shared<Skill>,), Option<Order>>("quote")?;
    let buy = program.bind_async::<(Order,), bool>("purchase")?;
    let mut actor = program.actor();
    let mut billing = Billing::default();
    let catalog = |price| SharedMap::from(Shared::new(BTreeMap::from([(7, Skill { price })])));
    let mut skills = catalog(30);
    let mut slot = Player::new(1);
    let expensive = catalog(101);
    assert_eq!(
        actor.scope_host(&quote, &mut slot, (expensive.get(&7).unwrap(),))?,
        None
    );
    assert_eq!(slot, Player::new(1));
    let first = actor
        .scope_host(&quote, &mut slot, (skills.get(&7).unwrap(),))?
        .unwrap();
    assert_eq!(slot.pending, Some(first.id));

    // Transport failure leaves the reservation unsettled. Retry the same order.
    let offline = actor.submit(buy, (first,))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    let (order, _, reply) = requests.try_recv().unwrap();
    assert_eq!(order, first);
    assert!(reply.fail(HostError::new("billing offline")));
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    let error = actor.read_outcome(&offline.outcome().unwrap()).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("billing offline"));
    let site = error.location().unwrap().source().unwrap();
    assert_eq!(site.uri(), MAIN);
    let span = site.span();
    assert_eq!(
        &GAME[span.start as usize..span.end as usize],
        "charge(order).await"
    );
    assert_eq!(billing.reconcile(first.id, &mut slot), Settlement::Unknown);
    assert_eq!((slot.gold, slot.pending), (70, Some(first.id)));

    let buyer = actor.submit(buy, (first,))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    let (charge, token, reply) = requests.try_recv().unwrap();

    skills = catalog(55);
    let mut peer = Player::new(2);
    let second = actor
        .scope_host(&quote, &mut peer, (skills.get(&7).unwrap(),))?
        .unwrap();
    let other = actor.submit(buy, (second,))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    let (abort, stop, late) = requests.try_recv().unwrap();
    assert_eq!((slot.gold, peer.gold), (70, 45));
    assert_eq!((charge.price, abort.price), (30, 55));
    let mut disconnected = mem::replace(&mut slot, Player::new(3));

    // Cancellation before commit. Keep the reservation until billing confirms the abort.
    other.cancel();
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert!(stop.check().is_err());
    assert_eq!(billing.reconcile(second.id, &mut peer), Settlement::Unknown);
    assert_eq!(peer.gold, 45);
    assert!(!billing.process(abort, &stop));
    assert!(!late.complete(false)?);
    assert_eq!(billing.reconcile(second.id, &mut peer), Settlement::Applied);
    assert_eq!(peer, Player::new(2));

    // Cancellation after commit loses the reply, even though the original price was charged.
    assert!(billing.process(charge, &token));
    assert_eq!(billing.charged, 30);
    buyer.cancel();
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert!(token.check().is_err());
    assert!(!reply.complete(true)?);
    for task in [buyer, other] {
        let outcome = task.outcome().unwrap();
        assert_eq!(
            outcome.result().unwrap_err().kind(),
            RuntimeErrorKind::Cancelled
        );
    }
    assert_eq!(
        billing.reconcile(first.id, &mut slot),
        Settlement::StaleSession
    );
    assert_eq!(slot, Player::new(3));
    assert_eq!(
        billing.reconcile(first.id, &mut disconnected),
        Settlement::Applied
    );
    assert_eq!(disconnected.gold, 70);
    assert!(disconnected.unlocked);

    let retry = actor.submit(buy, (first,))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    let (again, token, reply) = requests.try_recv().unwrap();
    assert!(reply.complete(billing.process(again, &token))?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert!(retry.outcome().unwrap().result().unwrap());
    assert_eq!(billing.charged, 30);
    assert_eq!(
        billing.reconcile(first.id, &mut disconnected),
        Settlement::AlreadySettled
    );
    Ok(())
}

fn add_gold(player: &mut Player, amount: i64) -> Result<(), NativeFault> {
    player.gold = i64::from(player.gold)
        .checked_add(amount)
        .and_then(|gold| i32::try_from(gold).ok())
        .ok_or(NativeFault::Failed("gold overflow"))?;
    Ok(())
}

#[test]
fn changing_a_host_parameter_requires_a_new_caller_and_installation() -> kagari::Result<()> {
    let cancel = CancellationToken::default();
    let original = Engine::builder()
        .module("game", |m| {
            m.host_type::<Player>()?;
            m.method("add_gold", |player: &mut Player, amount: i32| {
                add_gold(player, amount.into())
            })
        })?
        .build()?;
    let caller = include_str!("../fixtures/sdk/values/award.kgr");
    let bytes = stripped(&compiler(&original, &cancel)?, caller, &cancel)?;
    let live = original.load_bytes(&bytes)?;
    let award = live.bind_scoped::<Player, (i32,), i32>("award")?;
    let mut actor = live.actor();
    let mut player = Player::new(1);
    assert_eq!(actor.scope_host(&award, &mut player, (5,))?, 105);

    let updated = Engine::builder()
        .module("game", |m| {
            m.host_type::<Player>()?;
            m.method("add_gold", add_gold)
        })?
        .build()?;
    assert_ne!(
        original.registered_modules_fingerprint(),
        updated.registered_modules_fingerprint()
    );
    let session = compiler(&updated, &cancel)?;
    let failure = session
        .compile_source(SourceFile::new(MAIN, caller))
        .unwrap_err();
    let report = failure.diagnostics().unwrap();
    let [record] = report.records() else {
        panic!("expected one changed Host argument, got {report:?}");
    };
    assert_eq!(record.code, "E0204");
    assert_eq!(report.excerpt(record.span.unwrap()), Some("amount"));
    assert_eq!(record.labels.len(), 1);
    assert_eq!(record.labels[0].message, "expected `i64`, found `i32`");
    assert!(
        record
            .notes
            .iter()
            .any(|note| note.contains("game::Player::add_gold") && note.contains("i64")),
        "{record:?}"
    );

    check_editor_update(&original, &updated, &session, caller, record, &cancel)?;
    let fixed = include_str!("../fixtures/sdk/values/award-wide.kgr");
    let bytes = stripped(&session, fixed, &cancel)?;
    let replacement = updated.load_bytes(&bytes)?;
    let widened = replacement.bind_scoped::<Player, (i32,), i32>("award")?;
    assert_eq!(
        replacement
            .actor()
            .scope_host(&widened, &mut Player::new(2), (9,))?,
        109
    );
    let Err(Error::Link(error)) = original.load_bytes(&bytes) else {
        panic!("the original Host cannot bind the widened method");
    };
    assert!(
        matches!(&*error,
            LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch }
            if declaration.name() == Some("add_gold")
        ),
        "{error:?}"
    );
    // A script can name the installed import but cannot change its signature.
    let artifact = CompactArtifact::from_bytes(&bytes, &cancel)?;
    let code = artifact.program().program();
    let index = code
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("award"))
        .unwrap();
    let (patch, owners) = patch::replacement(code, index, &cancel);
    let bytes = patch
        .encode(live.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    let error = live
        .prepare_patch(&bytes, &owners, &cancel)
        .err()
        .expect("accepted a widened Host import");
    assert!(matches!(&error, Error::Artifact(_)), "{error:?}");
    assert_eq!(actor.scope_host(&award, &mut player, (7,))?, 112);
    Ok(())
}

fn check_editor_update(
    original: &Engine,
    updated: &Engine,
    session: &SourceSession,
    caller: &str,
    expected: &DiagnosticRecord,
    cancel: &CancellationToken,
) -> kagari::Result<()> {
    let project =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("host-award-{}", process::id()));
    fs::create_dir_all(&project)?;
    let path = project.join("award.kgr");
    fs::write(&path, caller)?;
    fs::write(
        project.join("Kagari.toml"),
        "declarations_dir='editor'\n[package]\nname='rules'\nversion='1.0.0'\nroot='award.kgr'\n[dependencies]\ngame={host='game'}\n",
    )?;
    let directory = project.join("editor");
    original.export_declarations(&directory)?;
    let mut editor = EditorWorkspace::from_disk(&project, cancel).unwrap();
    let file = editor
        .open(path.to_str().unwrap(), caller.to_owned())
        .unwrap();
    let previous = editor.analyze(cancel).unwrap();
    previous.check_program(file, cancel).unwrap();

    let conflict = editor
        .set_host_declarations(session.host_declarations(cancel)?, cancel)
        .unwrap_err();
    assert!(
        conflict.contains("stale Host declaration game"),
        "{conflict}"
    );
    assert!(
        matches!(editor.analyze(cancel),Err(error) if error.contains("stale Host declaration game"))
    );
    updated.export_declarations(&directory)?;
    assert!(editor.refresh_declarations(cancel).unwrap());

    let view = editor.analyze(cancel).unwrap();
    let errors = view.diagnostics(file, cancel).unwrap();
    let [error] = errors.as_slice() else {
        panic!("{errors:?}")
    };
    let record = view.diagnostic_record(file, error, |source| {
        if source.id() == file {
            DiagnosticSource::Editable
        } else {
            DiagnosticSource::ReadOnly
        }
    });
    assert_eq!(record.code, expected.code);
    assert_eq!(record.span.unwrap().range, expected.span.unwrap().range);
    assert_eq!(record.labels[0].message, expected.labels[0].message);
    previous.check_program(file, cancel).unwrap();
    Ok(())
}

#[test]
fn standalone_publication_preserves_provider_edges_for_the_editor() -> kagari::Result<()> {
    let cancel = CancellationToken::default();
    let engine = Engine::builder()
        .module("orders", ModuleBuilder::value_type::<Order>)?
        .module("app", |m| m.func("echo", |order: Order| order))?
        .build()?;
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("standalone-imports-{}", process::id()));
    let source = include_str!("../fixtures/sdk/values/standalone-imports.kgr");
    fs::create_dir_all(&root)?;
    let script = root.join("plugin.kgr");
    fs::write(&script, source)?;
    engine.compile_file(&script)?;
    engine.export_declarations(root.join(".kagari-host/declarations"))?;
    let mut editor = EditorWorkspace::from_disk(&root, &cancel).unwrap();
    let id = editor.open("plugin.kgr", source.into()).unwrap();
    let view = editor.analyze(&cancel).unwrap();
    view.check_program(id, &cancel).unwrap();
    let sources = view.physical_sources();
    let consumer = sources.file(id).unwrap().module_identity().package();
    let aliases = &sources
        .packages()
        .scope(consumer)
        .unwrap()
        .dependency_aliases;
    let app = sources.packages().scope(&aliases["app"]).unwrap();
    assert_eq!(app.dependency_aliases["orders"], aliases["orders"]);
    let orders = sources.packages().scope(&aliases["orders"]).unwrap();
    assert!(!orders.dependency_aliases.contains_key("app"));
    assert!(app.prelude.is_none() && orders.prelude.is_none());
    Ok(())
}
