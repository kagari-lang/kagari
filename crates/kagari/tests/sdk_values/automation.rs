//! The actor submits one batch. Rust commits each file independently.
use std::{collections::BTreeMap, sync::mpsc};

use kagari::{
    RuntimeErrorKind,
    advanced::{CancellationToken, SourceSession},
    engine::source::export,
    module::HostContract,
    prelude::*,
};
use kagari_source::source::SourceFile;

#[derive(KagariValue)]
struct Batch {
    #[kagari(as = "std::collections::HashMap")]
    requests: BTreeMap<String, u32>,
}

#[derive(Debug, PartialEq, KagariValue)]
struct FileOutcome {
    path: String,
    width: Result<u32, String>,
}

#[derive(Default)]
struct Disk {
    saved: BTreeMap<String, u32>,
    temporary: Option<(String, u32)>,
}

struct Save<'a>(&'a mut Disk);

impl Disk {
    fn stage(&mut self, path: String, width: u32) -> Save<'_> {
        assert!(self.temporary.replace((path, width)).is_none());
        Save(self)
    }
}

impl Save<'_> {
    fn commit(self) -> FileOutcome {
        let (path, width) = self.0.temporary.as_ref().unwrap();
        let width = if path.ends_with(".png") {
            self.0.saved.insert(path.clone(), *width);
            Ok(*width)
        } else {
            Err("unsupported format".to_owned())
        };
        FileOutcome {
            path: path.clone(),
            width,
        }
    }
}

impl Drop for Save<'_> {
    fn drop(&mut self) {
        self.0.temporary.take().unwrap();
    }
}

#[test]
fn resize_reports_each_file_and_releases_an_interrupted_save() -> kagari::Result<()> {
    let (list, listings) = mpsc::channel();
    let (save, batches) = mpsc::channel();
    let engine = Engine::builder()
        .with_std_modules([StdModule::Collections])
        .module("assets", |m| {
            m.value_type::<Batch>()?;
            m.value_type::<FileOutcome>()?;
            m.pending_func(
                "list_assets",
                move |done: Completion<Vec<String>>, _: CancellationToken| {
                    list.send(done).unwrap();
                    Ok(())
                },
            )?;
            m.pending_func(
                "save_batch",
                move |done: Completion<Vec<FileOutcome>>,
                      cancel: CancellationToken,
                      batch: Batch| {
                    save.send((batch, cancel, done)).unwrap();
                    Ok(())
                },
            )
        })?
        .build()?;
    let cancel = CancellationToken::default();
    let encoded = engine.host_contract().unwrap().to_bytes(&cancel)?;
    let contract = HostContract::from_bytes(&encoded, &cancel)?;
    let mut core = SourceSession::core(None, &cancel)?;
    let unavailable = core
        .bind_host_contract("assets", contract.clone(), &cancel)
        .unwrap_err();
    assert!(
        unavailable.to_string().contains("collection provider"),
        "{unavailable}"
    );
    let mut compiler = SourceSession::with_std_modules(None, [StdModule::Collections], &cancel)?;
    compiler.bind_host_contract("assets", contract, &cancel)?;
    let checked = compiler.compile_source(SourceFile::new(
        "memory:///automation.kgr",
        include_str!("../fixtures/sdk/values/automation.kgr"),
    ))?;
    let bytes = export(&checked, Default::default())?.to_bytes(&cancel)?;
    let program = engine.load_bytes(&bytes)?;
    let resize = program.bind_async::<(u32,), Vec<FileOutcome>>("resize")?;
    let mut actor = program.actor();
    let mut disk = Disk::default();
    for (width, interrupt) in [(64, None), (128, Some("b.png"))] {
        let task = actor.submit(resize, (width,))?;
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        assert!(batches.try_recv().is_err());
        let listing = listings.try_recv().unwrap();
        assert!(listing.complete(vec!["b.png".into(), "x.raw".into(), "a.png".into()])?);
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        let (batch, cancel, done) = batches.try_recv().unwrap();
        assert_eq!(batch.requests.len(), 3);
        let mut reports = Vec::new();
        // The host chooses filename order, independent of the script hash table.
        for (path, requested) in batch.requests {
            assert_eq!(requested, width);
            let stop = interrupt == Some(path.as_str());
            let staged = disk.stage(path, requested);
            if stop {
                task.cancel();
                assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
                assert!(cancel.check().is_err());
            }
            if cancel.check().is_err() {
                break;
            }
            reports.push(staged.commit());
        }
        assert!(disk.temporary.is_none());
        assert_eq!(done.complete(reports)?, interrupt.is_none());
        assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
        let outcome = actor.read_outcome(&task.outcome().unwrap());
        if interrupt.is_some() {
            assert_eq!(outcome.unwrap_err().kind(), RuntimeErrorKind::Cancelled);
        } else {
            assert_eq!(
                outcome?,
                [
                    FileOutcome {
                        path: "a.png".into(),
                        width: Ok(64)
                    },
                    FileOutcome {
                        path: "b.png".into(),
                        width: Ok(64)
                    },
                    FileOutcome {
                        path: "x.raw".into(),
                        width: Err("unsupported format".into())
                    },
                ]
            );
        }
    }
    assert_eq!(
        disk.saved,
        BTreeMap::from([("a.png".into(), 128), ("b.png".into(), 64)])
    );
    Ok(())
}
