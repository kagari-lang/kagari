//! External generator. The SDK sees only the captured package, never output paths or file policy.

use crate::{support::Project, ui::wire};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_package::{modules::VirtualSources, project::ProjectInputs};
use kagari_reflect::Declarations;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceDatabase};
use kagari_types::ty::TyKind;
use std::{fmt::Write, fs, num::NonZeroUsize};

const MAIN: &str = include_str!("fixtures/reflect/main.kgr");
const MODEL: &str = include_str!("fixtures/reflect/model.kgr");
const GENERATED: &str = "src/model/generated.kgr";

#[test]
fn embedded_queries_share_the_host_snapshot_and_its_core_provider() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let source = SourceFile::new(
        "embedded.kgr",
        include_str!("fixtures/reflect/embedded.kgr"),
    );
    let analysis = session.analyze_source(source, &cancel).unwrap();
    let project = analysis.snapshot();
    let root = project.module(analysis.root()).unwrap();
    let package = root.identity().package();
    let declarations = Declarations::for_package(project, package, &cancel).unwrap();
    assert_eq!(declarations.modules().len(), 1);
    let envelope = declarations.structs().next().unwrap();
    let payload = envelope.fields().next().unwrap();
    let signatures = declarations.signatures(&cancel).unwrap();
    let resolved = signatures.resolve(payload.ty(), &cancel).unwrap();
    let (definition, _) = resolved.ty.nominal_identity().unwrap();
    assert_eq!(definition.name(), Some("Option"));
    assert_ne!(definition.module().package(), package);
    assert!(root.checked_analysis().is_none());
    analysis.check(&cancel).unwrap();
}

#[derive(Default)]
struct Generator {
    sources: SourceDatabase,
    db: SemanticDb,
}

impl Generator {
    fn generate(&mut self, project: &Project) -> String {
        let cancel = CancellationToken::default();
        // The project has exactly three authored files. Mask just the owned output
        // with a real, empty child for discovery, even before the first write.
        let authored = ["Kagari.toml", "src/main.kgr", "src/model.kgr"].map(|path| {
            let text = fs::read_to_string(project.0.join(path)).unwrap();
            (path.to_owned(), text.into())
        });
        let mut files = VirtualSources::new(
            authored
                .into_iter()
                .chain([(GENERATED.to_owned(), "".into())]),
            &cancel,
        )
        .unwrap()
        .with_source_id("reflect-client")
        .unwrap();
        files.collect_parses();
        let inputs = ProjectInputs::load(&files, "", &Default::default(), &cancel).unwrap();
        let program = &inputs.programs()[""];
        let package = program.root().family.package_id();
        let sources = program.source_snapshot(&mut self.sources, &cancel).unwrap();
        self.db
            .configure_batch(NonZeroUsize::MIN, files.take_parses());
        let view = self.db.snapshot(sources, &cancel).unwrap();
        let declarations = Declarations::for_package(&view, &package, &cancel).unwrap();
        let child = declarations
            .modules()
            .find(|m| m.identity().path_eq(&["model", "generated"]))
            .unwrap();
        assert!(child.source().text().is_empty());

        let sample = declarations
            .structs()
            .find(|d| d.module().identity().path_eq(&["model"]) && d.name() == Some("Sample"))
            .unwrap();
        let mut output = String::from("pub fn score(x: crate::model::Sample) -> i32 {\n    11");
        let mut signatures = None;
        for field in sample.fields() {
            if let Some(weight) = field.attributes().one("calc::weight").unwrap() {
                let factor = weight.require::<u32>("factor").unwrap();
                let checked =
                    signatures.get_or_insert_with(|| declarations.signatures(&cancel).unwrap());
                let resolved = checked.resolve(field.ty(), &cancel).unwrap();
                let TyKind::Builtin(scalar) = resolved.ty.kind() else {
                    panic!("expected a scalar count")
                };
                // Weight each count by the encoded byte width of one integer.
                let (bits, _) = scalar.integer_layout().unwrap();
                let bytes = bits / u8::BITS;
                write!(
                    output,
                    " + (x.{} as i32) * {factor} * {bytes}",
                    field.name()
                )
                .unwrap();
            }
        }
        output.push_str("\n}\n");
        assert_eq!(view.signature_reuse().is_some(), signatures.is_some());
        assert!(view.modules().all(|m| m.checked_analysis().is_none()));
        output
    }

    fn generate_and_run(&mut self, project: &Project, should_write: bool, expected: i32) {
        let path = project.0.join(GENERATED);
        let read = || {
            path.try_exists()
                .unwrap()
                .then(|| fs::read_to_string(&path).unwrap())
        };
        let previous = read();
        let output = self.generate(project);
        assert_eq!(read(), previous, "generation modified the physical output");
        let changed = previous.as_ref() != Some(&output);
        assert_eq!(changed, should_write);
        if changed {
            project.write(GENERATED, &output);
        }
        let run = project.run(&["run", "--quiet", "--no-incremental"]);
        assert_eq!(run.status.code(), Some(expected), "{run:?}");
    }
}

#[test]
fn generated_child_tracks_field_attributes_and_obeys_visibility() {
    let project = Project::new();
    let mut generator = Generator::default();
    project.write(
        "Kagari.toml",
        "[package]\nname='reflect'\nversion='1.0.0'\nroot='src/main.kgr'\n",
    );
    project.write("src/main.kgr", MAIN);
    let plain = MODEL.replace("    #[calc::weight(factor = 3)]\n", "");
    project.write("src/model.kgr", &plain);
    generator.generate_and_run(&project, true, 11);
    generator.generate_and_run(&project, false, 11);

    project.write(GENERATED, "fn (");
    generator.generate_and_run(&project, true, 11);
    project.write("src/model.kgr", MODEL);
    generator.generate_and_run(&project, true, 32);
    let weighted = MODEL.replace("factor = 3", "factor = 5");
    project.write("src/model.kgr", &weighted);
    generator.generate_and_run(&project, true, 46);

    // Keep the annotated field spelling and value unchanged. Only its import
    // now selects the two-byte Count, so the weighted term doubles.
    let wide = weighted.replace("use self::narrow::Count;", "use self::wide::Count;");
    project.write("src/model.kgr", &wide);
    generator.generate_and_run(&project, true, 81);
    let outsider = fs::read_to_string(project.0.join(GENERATED)).unwrap();
    project.write(
        "src/model.kgr",
        &wide.replace("    #[calc::weight(factor = 5)]\n", ""),
    );
    generator.generate_and_run(&project, true, 11);

    // The same generated read loses access outside the declaring module's tree.
    project.write("src/main.kgr", &format!("mod outsider;\n{MAIN}"));
    project.write("src/outsider.kgr", &outsider);
    let check = project.run(&["check", "--message-format=json"]);
    let report = wire::report(&check, "check", [0, 1, 0]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{check:?}")
    };
    assert_eq!(error.code, "E0101");
    let location = error.location.as_ref().unwrap();
    assert!(location.path.ends_with("src/outsider.kgr"));
    assert_eq!(
        &outsider[location.byte_start..location.byte_end],
        "x.points"
    );
}
