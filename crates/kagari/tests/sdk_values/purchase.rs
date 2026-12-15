//! The script awaits a spawned quote before it queues the actual charge.

use std::{
    pin::pin,
    sync::mpsc::{self, Receiver},
    task::{Context, Poll, Waker},
    thread,
};

use kagari::{
    ExecutionError, RuntimeErrorKind,
    advanced::{BoxFuture, CancellationToken, FutureRoot, HostError},
    prelude::*,
};
use kagari_bytecode::artifact::CompactArtifact;

const SOURCE: &str = include_str!("../fixtures/sdk/values/purchase.kgr");

#[derive(Debug, PartialEq, KagariValue)]
struct BuyReq {
    player: String,
    amount: i32,
}

#[derive(Debug, PartialEq, KagariValue)]
struct BuyResp {
    player: String,
    amount: i32,
}

type Reply = Result<BuyResp, String>;

fn request(amount: i32) -> BuyReq {
    BuyReq {
        player: "凌".into(),
        amount,
    }
}

struct Shop {
    starts: Receiver<CancellationToken>,
    jobs: Receiver<BoxFuture>,
    payments: Receiver<(BuyReq, Completion<Reply>, CancellationToken)>,
}

impl Shop {
    fn install() -> kagari::Result<(Engine, Self)> {
        let (start, starts) = mpsc::channel();
        let (spawn, jobs) = mpsc::channel();
        let (pay, payments) = mpsc::channel();
        let engine = Engine::builder()
            .with_async_spawner(move |job| spawn.send(job).unwrap())
            .module("shop", |module| {
                module.value_type::<BuyReq>()?;
                module.value_type::<BuyResp>()?;
                module.async_func("quote", move |token: CancellationToken, req: BuyReq| {
                    start.send(token).unwrap();
                    async move {
                        match req.amount {
                            -1 => panic!("private worker details"),
                            0 => Err("empty order".to_owned()),
                            n => Ok(BuyResp {
                                player: req.player,
                                amount: n + 2,
                            }),
                        }
                    }
                })?;
                module.pending_func(
                    "charge",
                    move |done: Completion<Reply>,
                          token: CancellationToken,
                          req: BuyReq|
                          -> Result<(), NativeFault> {
                        pay.send((req, done, token)).unwrap();
                        Ok(())
                    },
                )
            })?
            .build()?;
        Ok((
            engine,
            Self {
                starts,
                jobs,
                payments,
            },
        ))
    }

    fn assert_idle(&self) {
        assert!(self.starts.try_recv().is_err());
        assert!(self.jobs.try_recv().is_err());
        assert!(self.payments.try_recv().is_err());
    }

    fn run_quote(&self) {
        self.starts.try_recv().unwrap().check().unwrap();
        run_worker(self.jobs.try_recv().unwrap());
    }
}

fn run_worker(mut job: BoxFuture) {
    thread::spawn(move || {
        let mut cx = Context::from_waker(Waker::noop());
        assert!(job.as_mut().poll(&mut cx).is_ready());
    })
    .join()
    .unwrap();
}

fn assert_failure(error: &ExecutionError, message: &str, expression: &str) {
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains(message), "{error}");
    let site = error.location().unwrap().source().unwrap();
    assert!(site.uri().ends_with("main.kgr"));
    let span = site.span();
    assert_eq!(&SOURCE[span.start as usize..span.end as usize], expression);
}

#[test]
fn purchase_awaits_cold_workers_and_host_payments() -> kagari::Result<()> {
    let (engine, shop) = Shop::install()?;
    let bytes = engine.export_bytes(SOURCE)?;
    let (_, source) = CompactArtifact::from_bytes(&bytes, &CancellationToken::default())
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let compiled = engine.compile(SOURCE)?;
    let stripped = engine.load_bytes(&bytes)?;
    for program in [&compiled, &stripped] {
        let mut actor = program.actor();
        let cold = program.bind::<(BuyReq, bool), FutureRoot<Reply>>("request")?;
        for pay in [false, true] {
            drop(actor.call(cold, (request(5), pay))?);
        }
        shop.assert_idle();

        let buy = program.bind_async::<(BuyReq,), Reply>("purchase")?;
        let mut cx = Context::from_waker(Waker::noop());
        let mut call = pin!(actor.call_async(buy, (request(5),)));
        assert!(call.as_mut().poll(&mut cx).is_pending());
        shop.run_quote();
        assert!(shop.payments.try_recv().is_err());
        assert!(call.as_mut().poll(&mut cx).is_pending());
        let (charge, done, token) = shop.payments.try_recv().unwrap();
        // Both calls snapshot their argument before request() resets its amount.
        assert_eq!(charge, request(7));
        token.check().unwrap();
        assert!(done.complete(Ok(BuyResp {
            player: charge.player,
            amount: charge.amount
        }))?);
        let Poll::Ready(response) = call.as_mut().poll(&mut cx) else {
            panic!("the confirmed purchase is still parked");
        };
        assert_eq!(
            response?,
            Ok(BuyResp {
                player: "凌".into(),
                amount: 7
            })
        );
        shop.assert_idle();
    }

    failed_purchases(&stripped, &shop)?;
    cancel_purchases(&stripped, &shop)
}

fn failed_purchases(program: &Program, shop: &Shop) -> kagari::Result<()> {
    let mut actor = program.actor();
    let buy = program.bind_async::<(BuyReq,), Reply>("purchase")?;
    let denied = actor.submit(buy, (request(0),))?;
    let panicked = actor.submit(buy, (request(-1),))?;
    let offline = actor.submit(buy, (request(3),))?;
    shop.assert_idle();
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    for _ in 0..3 {
        shop.run_quote();
    }
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert_eq!(
        actor.read_outcome(&denied.outcome().unwrap())?,
        Err("empty order".into())
    );
    let failure = actor
        .read_outcome(&panicked.outcome().unwrap())
        .unwrap_err();
    assert_failure(&failure, "Native worker panicked", "offer.await");
    assert!(!failure.to_string().contains("private worker details"));

    let (charge, done, _) = shop.payments.try_recv().unwrap();
    assert_eq!(charge, request(5));
    assert!(offline.outcome().is_none());
    assert!(done.fail(HostError::new("billing offline")));
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    let failure = actor.read_outcome(&offline.outcome().unwrap()).unwrap_err();
    assert_failure(&failure, "billing offline", "payment.await");
    shop.assert_idle();
    Ok(())
}

fn cancel_purchases(program: &Program, shop: &Shop) -> kagari::Result<()> {
    let mut actor = program.actor();
    let buy = program.bind_async::<(BuyReq,), Reply>("purchase")?;
    let scope = actor.task_scope();
    let future = actor.create_future(buy, (request(9),), &CancellationToken::default())?;
    let scoped = scope.spawn(&mut actor, &future)?;
    let other = actor.submit(buy, (request(2),))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    shop.run_quote();
    let token = shop.starts.try_recv().unwrap();
    token.check().unwrap();
    other.cancel();
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert!(token.check().is_err());
    run_worker(shop.jobs.try_recv().unwrap());
    let (charge, done, owner) = shop.payments.try_recv().unwrap();
    assert_eq!(charge, request(11));
    owner.check().unwrap();
    scope.close(&mut actor)?;
    assert!(owner.check().is_err());
    assert!(!done.complete(Err("late".into()))?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    for task in [scoped, other] {
        let error = actor.read_outcome(&task.outcome().unwrap()).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    }
    shop.assert_idle();
    Ok(())
}
