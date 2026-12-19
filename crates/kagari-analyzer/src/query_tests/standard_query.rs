use crate::AnalyzerQueries;
use crate::file::FileQueries;
use crate::query_tests::{
    fixture_module, native::insert_bindings, project_packages, set_fixture, with_foundation,
    with_standard_sources,
};
use kagari_types::{language::Protocol, ty::Ty};
// Source query regressions, including native implementations and protocol views.
use kagari_sema::{db::SemanticDb, declarations::DeclarationId};

#[cfg(test)]
mod tests {
    use super::*;

    use kagari_source::source_database::{SourceDatabase, SourceLayer};

    #[test]
    fn incomplete_members_keep_standard_candidates_across_snapshots() {
        let mut sources = SourceDatabase::default();
        let text = "fn main() { val text=[1]; text. }";
        let file = sources
            .set("main.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let mut db = SemanticDb::default();
        let old = db
            .snapshot(
                with_standard_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        let offset = text.find("text. ").unwrap() + 5;
        let candidates = FileQueries::new(old.module(file).unwrap(), &Default::default())
            .unwrap()
            .method_completions(offset, &Default::default())
            .unwrap();
        assert!(candidates.iter().any(|item| item.label == "len"));
        sources
            .set(
                "main.kgr",
                "fn main() { missing; }".into(),
                SourceLayer::Overlay,
            )
            .unwrap();
        let _new = db
            .snapshot(
                with_standard_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        assert_eq!(
            FileQueries::new(old.module(file).unwrap(), &Default::default())
                .unwrap()
                .method_completions(offset, &Default::default())
                .unwrap(),
            candidates
        );
    }
}

#[cfg(test)]
mod trait_tests {
    use super::*;

    use kagari_source::source_database::{SourceDatabase, SourceLayer};

    #[test]
    fn authored_defaults_navigate_to_source_and_expose_checked_signatures() {
        let text = include_str!("../../tests/fixtures/native-default-query.kgr");
        let mut sources = SourceDatabase::default();
        let file = set_fixture(
            &mut sources,
            "defaults.kgr",
            fixture_module("pkg", &[]),
            text,
        );
        let expected_file = insert_bindings(&mut sources);
        let snapshot = SemanticDb::default()
            .snapshot(
                project_packages(sources.snapshot(), &[("pkg", "demo", "demo")]),
                &Default::default(),
            )
            .unwrap();
        let analysis = snapshot.module(file).unwrap();
        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{:?}",
            analysis.analyze(&Default::default()).unwrap().diagnostics()
        );
        for name in ["read", "fixed"] {
            let offset = text.find(&format!(".{name}(")).unwrap() + 1;
            let api = snapshot
                .queries()
                .documentation_at(file, offset, &Default::default())
                .unwrap()
                .unwrap();
            assert_eq!(api.declaration.name, name);
            assert_eq!(api.documentation, format!("Native {name} contract."));
            assert_eq!(
                api.declaration.source_location().unwrap().file,
                expected_file
            );
            let signature = FileQueries::new(analysis, &Default::default())
                .unwrap()
                .call_signature_at(offset)
                .unwrap();
            assert_eq!(signature.declaration, api.declaration.id.clone());
            assert!(signature.parameters.is_empty());
            assert_eq!(
                signature.result,
                Ty::builtin(kagari_types::scalar::BuiltinType::I32)
            );
        }
    }

    #[test]
    fn standard_trait_members_keep_source_identity_without_user_shadowing() {
        let mut sources = SourceDatabase::default();
        let text = include_str!("../../tests/fixtures/standard-trait-query.kgr");
        let file = sources
            .set("untitled:traits.kgr", text.into(), SourceLayer::Overlay)
            .unwrap();
        let snapshot = SemanticDb::default()
            .snapshot(
                with_standard_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        let analysis = snapshot.module(file).unwrap();
        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{:?}",
            analysis.analyze(&Default::default()).unwrap().diagnostics()
        );
        let queries = snapshot.queries();
        for (reference, name, docs) in [
            ("Equal>", "Eq", "Marks equality as reflexive"),
            (
                "eq(b)",
                "eq",
                "Returns true if `self` and `other` are equal",
            ),
        ] {
            let offset = text.find(reference).unwrap();
            let target = queries
                .definition_at(file, offset, &Default::default())
                .unwrap()
                .unwrap();
            let item = queries
                .documentation_at(file, offset, &Default::default())
                .unwrap()
                .unwrap();
            assert_eq!(item.declaration.id, target.id);
            assert!(item.documentation.starts_with(docs), "{item:?}");
            let location = target.source_location().unwrap();
            let source = snapshot.source(location.file).unwrap();
            assert_eq!(source.name(), "kagari-core:///core/cmp.kgr");
            let range = source.local_range(location).unwrap();
            assert_eq!(&source.text()[range.start..range.end], name);
        }
        let user = snapshot
            .queries()
            .documentation_at(file, text.find("get(7)").unwrap(), &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(user.declaration.name, "get");
        assert_eq!(user.declaration.source_location().unwrap().file, file);
        assert!(user.documentation.is_empty());
        let iterator = analysis
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .aggregates
            .trait_(&Protocol::Iterator.definition())
            .unwrap();
        let member = iterator.associated_types.keys().next().unwrap();
        let declaration = snapshot
            .declaration(&DeclarationId::Definition(member.clone()))
            .unwrap();
        assert_eq!(declaration.name, "Item");
        assert_eq!(
            snapshot
                .source(declaration.source_location().unwrap().file)
                .unwrap()
                .name(),
            "kagari-core:///core/iter.kgr"
        );
    }
}

#[cfg(test)]
mod interpolation_queries {
    use super::*;

    use kagari_source::source_database::{SourceDatabase, SourceLayer};

    #[test]
    fn hole_bindings_retain_original_locations_and_survive_snapshot_rebasing() {
        let text =
            "fn render(value:i32)->String { \"中文 😀\r\n{value}\" }\r\nfn broken() { missing; }";
        let mut sources = SourceDatabase::default();
        let file = sources
            .set("queries.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let mut db = SemanticDb::default();
        let old = db
            .snapshot(with_foundation(sources.snapshot()), &Default::default())
            .unwrap();
        let offset = text.find("{value}").unwrap() + 1;
        let original = FileQueries::new(old.module(file).unwrap(), &Default::default())
            .unwrap()
            .definition_at(offset)
            .unwrap()
            .clone();
        assert_eq!(original.name, "value");
        assert_eq!(
            FileQueries::new(old.module(file).unwrap(), &Default::default())
                .unwrap()
                .type_at(offset),
            Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
        );
        let prefix = "// shifted 😀\r\n";
        sources
            .set(
                "queries.kgr",
                format!("{prefix}{text}"),
                SourceLayer::Overlay,
            )
            .unwrap();
        let new = db
            .snapshot(with_foundation(sources.snapshot()), &Default::default())
            .unwrap();
        let moved = FileQueries::new(new.module(file).unwrap(), &Default::default())
            .unwrap()
            .definition_at(offset + prefix.len())
            .unwrap();
        assert_eq!(
            moved.source_location().unwrap().range.start,
            original.source_location().unwrap().range.start + prefix.len()
        );
        assert_eq!(
            FileQueries::new(old.module(file).unwrap(), &Default::default())
                .unwrap()
                .definition_at(offset),
            Some(&original)
        );
    }
}
