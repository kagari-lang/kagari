use super::{MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity, PackageId, PackedPath, SegmentList};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{DeserializeSeed, Error as DecodeError, SeqAccess, Unexpected, Visitor},
    ser::{Error as EncodeError, SerializeStruct},
};
use std::fmt;

impl Serialize for PackageId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_newtype_struct("PackageId", self.as_str())
    }
}

#[derive(Deserialize)]
#[serde(rename = "PackageId")]
struct WirePackageId(#[serde(deserialize_with = "deserialize_package_name")] PackageId);

fn deserialize_package_name<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<PackageId, D::Error> {
    deserializer.deserialize_str(PackageNameVisitor)
}

struct PackageNameVisitor;

impl Visitor<'_> for PackageNameVisitor {
    type Value = PackageId;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a string")
    }

    fn visit_str<E: DecodeError>(self, name: &str) -> Result<PackageId, E> {
        Ok(PackageId::from(name))
    }

    fn visit_bytes<E: DecodeError>(self, bytes: &[u8]) -> Result<PackageId, E> {
        self.visit_str(utf8_text(bytes)?)
    }
}

impl<'de> Deserialize<'de> for PackageId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(WirePackageId::deserialize(deserializer)?.0)
    }
}

impl Serialize for SegmentList<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.clone())
    }
}

impl Serialize for ModuleIdentity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !self.within_path_limit() {
            return Err(EncodeError::custom(COUNT_ERROR));
        }
        let mut fields = serializer.serialize_struct("ModuleIdentity", 2)?;
        fields.serialize_field("package", self.package())?;
        fields.serialize_field("path", &SegmentList(self.segments()))?;
        fields.end()
    }
}

#[derive(Deserialize)]
#[serde(rename = "ModuleIdentity")]
struct WireModuleIdentity {
    package: PackageId,
    #[serde(deserialize_with = "deserialize_packed_path")]
    path: PackedPath,
}

impl<'de> Deserialize<'de> for ModuleIdentity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = WireModuleIdentity::deserialize(deserializer)?;
        Ok(wire.path.finish(wire.package))
    }
}

const COUNT_ERROR: &str = "module identity path segment count limit exceeded";

struct PathVisitor;

impl<'de> Visitor<'de> for PathVisitor {
    type Value = PackedPath;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a bounded sequence of module path segments")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<PackedPath, A::Error> {
        if sequence
            .size_hint()
            .is_some_and(|n| n > MAX_IDENTITY_PATH_SEGMENTS)
        {
            return Err(DecodeError::custom(COUNT_ERROR));
        }
        let mut path = PackedPath::default();
        while sequence
            .next_element_seed(AppendSegment(&mut path))?
            .is_some()
        {}
        Ok(path)
    }
}

struct AppendSegment<'a>(&'a mut PackedPath);

impl<'de> DeserializeSeed<'de> for AppendSegment<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        if self.0.ends.len() >= MAX_IDENTITY_PATH_SEGMENTS {
            return Err(DecodeError::custom(COUNT_ERROR));
        }
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for AppendSegment<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a module path segment string")
    }

    fn visit_str<E: DecodeError>(self, segment: &str) -> Result<(), E> {
        self.0.push(segment).map_err(DecodeError::custom)
    }

    fn visit_bytes<E: DecodeError>(self, bytes: &[u8]) -> Result<(), E> {
        self.visit_str(utf8_text(bytes)?)
    }
}

fn utf8_text<E: DecodeError>(bytes: &[u8]) -> Result<&str, E> {
    str::from_utf8(bytes).map_err(|_| E::invalid_value(Unexpected::Bytes(bytes), &"a string"))
}

fn deserialize_packed_path<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<PackedPath, D::Error> {
    deserializer.deserialize_seq(PathVisitor)
}
