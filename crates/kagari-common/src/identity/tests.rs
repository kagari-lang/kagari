use super::*;
use bincode::Options;
use serde::de::value::{Error as ValueError, SeqDeserializer};
use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasherDefault;
use std::hash::DefaultHasher;

#[derive(Serialize)]
struct ReferenceWire {
    package: String,
    path: Vec<String>,
}

impl ReferenceWire {
    fn new(package: &str, path: &[&str]) -> Self {
        Self {
            package: package.to_owned(),
            path: path.iter().map(|s| (*s).to_owned()).collect(),
        }
    }
}

#[test]
#[cfg(target_pointer_width = "64")]
fn shared_handle_sizes() {
    assert_eq!(size_of::<ModuleIdentity>(), 8);
    assert_eq!(size_of::<Option<ModuleIdentity>>(), 8);
    assert_eq!(size_of::<PackageId>(), 16);
    assert_eq!(size_of::<Option<PackageId>>(), 16);
}

#[test]
fn packages_support_borrowed_map_keys() {
    let key = PackageId::new("a::b");
    let hashed = HashMap::from([(key.clone(), 1)]);
    let ordered = BTreeMap::from([(PackageId::from("a"), 2), (key, 1)]);
    assert_eq!(hashed.get("a::b"), Some(&1));
    assert_eq!(ordered.get("a::b"), Some(&1));
}

#[test]
fn identity_key_agrees_across_navigation_and_wire() {
    let root = ModuleIdentity::root("p");
    let id = ModuleIdentity::new("p", ["ab", "c"]).unwrap();
    let hash = BuildHasherDefault::<DefaultHasher>::default();
    let wire = codec()
        .serialize(&ReferenceWire::new("p", &["ab", "c"]))
        .unwrap();
    assert_eq!(codec().serialize(&id).unwrap(), wire);
    let deeper = id.child("leaf").unwrap();
    for same in [
        root.child("ab").unwrap().child("c").unwrap(),
        root.join(["ab", "c"]).unwrap(),
        deeper.parent().unwrap(),
        deeper.prefix(2).unwrap(),
        codec().deserialize(&wire).unwrap(),
    ] {
        assert_eq!(same, id);
        assert_eq!(same.cmp(&id), Ordering::Equal);
        assert_eq!(hash.hash_one(&same), hash.hash_one(&id));
    }
    let empty = id.prefix(0).unwrap();
    assert_eq!(root, empty);
    assert_eq!(hash.hash_one(&root), hash.hash_one(&empty));
    let different = ModuleIdentity::new("p", ["a", "bc"]).unwrap();
    assert_ne!(id, different);
    let keys = HashMap::from([(id.clone(), 1), (different, 2)]);
    assert_eq!(keys.get(&deeper.parent().unwrap()), Some(&1));
    assert_eq!(keys.get(&root.join(["a", "bc"]).unwrap()), Some(&2));
    assert_eq!(root.parent(), None);
    assert_eq!(id.prefix(3), None);
}

#[test]
fn json_object_preserves_package_and_path_segments() {
    let wire = r#"{"path":["a::b","","文"],"package":"p::q"}"#;
    let id: ModuleIdentity = serde_json::from_str(wire).unwrap();
    assert_eq!(id.package(), "p::q");
    assert!(id.path_eq(&["a::b", "", "文"]));
    let expected: serde_json::Value = serde_json::from_str(wire).unwrap();
    assert_eq!(serde_json::to_value(&id).unwrap(), expected);
}

#[test]
fn sequence_package_and_byte_segments_decode_as_utf8() {
    // This format presents both the newtype and the path as sequences, and
    // their contents as bytes rather than strings.
    let decode = |package: &[u8], segment: &[u8]| {
        let fields = [vec![package], vec![segment]];
        ModuleIdentity::deserialize(SeqDeserializer::<_, ValueError>::new(fields.into_iter()))
    };
    let id = decode("文".as_bytes(), "é".as_bytes()).unwrap();
    assert_eq!(id.package(), "文");
    assert!(id.path_eq(&["é"]));
    for error in [decode(&[0xff], b"ok"), decode(b"ok", &[0xff])] {
        assert!(
            error
                .unwrap_err()
                .to_string()
                .contains("invalid value: byte array")
        );
    }
    assert_eq!(
        decode(b"ok", &vec![b'x'; usize::from(u16::MAX) + 1])
            .unwrap_err()
            .to_string(),
        ModuleIdentityError::PathByteLimit.to_string()
    );
}

#[test]
fn package_sequence_is_a_wrapper_not_string_content() {
    let empty = SeqDeserializer::<_, ValueError>::new(std::iter::empty::<&str>());
    assert!(
        PackageId::deserialize(empty)
            .unwrap_err()
            .to_string()
            .contains("invalid length 0")
    );
    // JSON enters through visit_newtype_struct: its content must be a string,
    // not another wrapper. The same array at the visit_seq boundary is valid.
    assert!(serde_json::from_str::<PackageId>(r#"["p"]"#).is_err());
}

#[test]
fn order_uses_opaque_package_then_lexical_segments() {
    let root = ModuleIdentity::root("p");
    let empty = root.child("").unwrap();
    let a = root.child("a").unwrap();
    let nested = a.child("z").unwrap();
    assert!(root < empty && empty < a && a < nested);
    assert!(nested < root.child("a0").unwrap());
    let other_package = ModuleIdentity::root("p::a");
    assert!(a.child("").unwrap() < other_package);
    assert_eq!(a.child("").unwrap().to_string(), other_package.to_string());
}

#[test]
fn logical_format_and_segment_views() {
    let root = ModuleIdentity::root("pkg");
    assert_eq!(root.to_string(), "pkg::");
    assert_eq!(root.last_segment(), None);
    assert!(root.is_root());
    let id = root.join(["a", "b"]).unwrap();
    assert_eq!(id.to_string(), "pkg::a::b");
    assert_eq!(
        format!("{id:?}"),
        r#"ModuleIdentity { package: PackageId("pkg"), path: ["a", "b"] }"#
    );
    let id = id.join(["", "文", ""]).unwrap();
    assert!(!id.is_root());
    assert_eq!(id.path_len(), 5);
    assert!(id.path_eq(&["a", "b", "", "文", ""]));
    assert!(!id.path_eq(&["a", "b", "", "文"]));
    assert_eq!(id.last_segment(), Some(""));
    assert_eq!(id.segment(3), Some("文"));
    assert_eq!(id.segment(usize::MAX), None);
    let mut it = id.segments();
    assert_eq!(it.next_back(), Some(""));
    assert_eq!(it.next(), Some("a"));
    assert_eq!(it.len(), 3);
    assert!(it.rev().eq(["文", "", "b"]));
    assert_eq!(
        ModuleIdentity::default(),
        ModuleIdentity::root("source-file:3c616e6f6e796d6f75733e")
    );
}

#[test]
fn prefix_queries_compare_both_bytes_and_boundaries() {
    let id = ModuleIdentity::new("p", ["a", "bc", "x"]).unwrap();
    let other = ModuleIdentity::new("q", ["a", "bc", "y"]).unwrap();
    let root = ModuleIdentity::root("p");
    assert!(id.is_within(&root) && id.is_within(&id));
    assert!(other.path_starts_with(&root) && !other.is_within(&root));
    assert!(other.path_prefix_starts_with(2, &id, 2));
    assert!(!other.path_starts_with(&id));
    assert!(!id.path_prefix_starts_with(1, &other, 2));
    assert!(!id.path_prefix_starts_with(4, &other, 0));
    assert!(!id.path_prefix_starts_with(3, &root, 1));
    assert!(!id.path_starts_with(&ModuleIdentity::new("p", ["ab", "c"]).unwrap()));
}

#[test]
fn packed_byte_limit_is_inclusive_and_counts_utf8_not_separators() {
    let first = "a".repeat(65_533);
    let base = ModuleIdentity::new("pkg", [first.as_str()]).unwrap();
    let accepted = [first.as_str(), "é"];
    let exact = ModuleIdentity::new("pkg", accepted).unwrap();
    assert_eq!(base.child("é").unwrap(), exact);
    assert_eq!(exact.child("").unwrap().path_len(), 3);
    let wire = codec()
        .serialize(&ReferenceWire::new("pkg", &accepted))
        .unwrap();
    assert_eq!(codec().deserialize::<ModuleIdentity>(&wire).unwrap(), exact);
    let rejected = [first.as_str(), "文"];
    assert_eq!(
        ModuleIdentity::new("pkg", rejected),
        Err(ModuleIdentityError::PathByteLimit)
    );
    assert_eq!(base.join(["文"]), Err(ModuleIdentityError::PathByteLimit));
    let wire = codec()
        .serialize(&ReferenceWire::new("pkg", &rejected))
        .unwrap();
    assert_eq!(
        codec()
            .deserialize::<ModuleIdentity>(&wire)
            .unwrap_err()
            .to_string(),
        "module identity path byte length limit exceeded"
    );
}

#[test]
fn source_validation_remains_separate_from_representation() {
    let invalid = ModuleIdentity::new("p::1", ["bad-segment"]).unwrap();
    assert!(invalid.within_path_limit());
    assert_eq!(
        invalid.validate_source(),
        Err(ModuleIdentityError::InvalidSegment("bad-segment".into()))
    );
    assert_eq!(
        ModuleIdentity::root("").validate_source(),
        Err(ModuleIdentityError::EmptyPackage)
    );
    let limit = ModuleIdentity::new("p::1", ["a"; MAX_IDENTITY_PATH_SEGMENTS]).unwrap();
    assert_eq!(limit.validate_source(), Ok(()));
    let over = limit.child("").unwrap();
    assert!(!over.within_path_limit());
    assert_eq!(over.validate_source(), Err(ModuleIdentityError::PathLimit));
}

fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
}

#[test]
fn definition_kind_wire_tags_preserve_existing_order() {
    let kinds = [
        DefinitionKind::Function,
        DefinitionKind::Const,
        DefinitionKind::Module,
        DefinitionKind::Struct,
        DefinitionKind::Field,
        DefinitionKind::Enum,
        DefinitionKind::Trait,
        DefinitionKind::Impl,
        DefinitionKind::Method,
        DefinitionKind::Variant,
        DefinitionKind::AssociatedType,
        DefinitionKind::Static,
        DefinitionKind::TypeAlias,
        DefinitionKind::NativeType,
        DefinitionKind::HostType,
    ];
    for (tag, kind) in (0u32..).zip(kinds) {
        let bytes = tag.to_le_bytes();
        assert_eq!(codec().serialize(&kind).unwrap(), bytes);
        assert_eq!(codec().deserialize::<DefinitionKind>(&bytes).unwrap(), kind);
    }
}

#[test]
fn identity_path_lengths_are_checked_before_decoding_segments() {
    let module = ModuleIdentity::single_file("main.kgr");
    let package_bytes = codec().serialize(module.package()).unwrap();
    for count in [MAX_IDENTITY_PATH_SEGMENTS as u64 + 1, u64::MAX] {
        let mut bytes = package_bytes.clone();
        bytes.extend(count.to_le_bytes()); // No element bytes: decoding one would yield EOF instead.
        let error = codec().deserialize::<ModuleIdentity>(&bytes).unwrap_err();
        assert_eq!(
            error.to_string(),
            "module identity path segment count limit exceeded"
        );
    }

    let id = DefinitionPath {
        module,
        path: vec![DefinitionPathSegment {
            kind: DefinitionKind::Function,
            name: "main".into(),
            occurrence: 0,
        }],
    };
    let mut bytes = codec().serialize(&id).unwrap();
    let count_offset = codec().serialized_size(&id.module).unwrap() as usize;
    bytes[count_offset..count_offset + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    let error = codec().deserialize::<DefinitionPath>(&bytes).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("definition identity path segment count limit exceeded")
    );
}
