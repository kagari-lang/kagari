//! Rust reserves the quote before submission and settles by order ID after disconnect.

use std::{
    collections::BTreeMap,
    mem,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

use kagari::{RuntimeErrorKind, advanced::CancellationToken, prelude::*};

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
            m.method(
                "Player",
                "reserve",
                move |player: &mut Player, price: i32| {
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
                },
            )?;
            m.pending_func(
                "charge",
                move |done: Completion<bool>, token: CancellationToken, order: Order| {
                    send.send((order, token, done)).unwrap();
                    Ok(())
                },
            )
        })?
        .build()?;
    let program = engine.compile(include_str!("../fixtures/sdk/values/game.kgr"))?;
    let quote = program.bind_scoped::<Player, (Shared<Skill>,), Option<Order>>("quote")?;
    let buy = program.bind_async::<(Order,), bool>("purchase")?;
    let mut actor = program.actor();
    let mut billing = Billing::default();
    let catalog = |price| SharedMap::from(Shared::new(BTreeMap::from([(7, Skill { price })])));
    let mut skills = catalog(30);
    let mut slot = Player::new(1);
    let first = actor
        .scope_host(&quote, &mut slot, (skills.get(&7).unwrap(),))?
        .unwrap();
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
