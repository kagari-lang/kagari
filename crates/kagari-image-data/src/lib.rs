//! Raw executable inputs only. Provider maps and binding authority stay with
//! Core and Std. A standalone Bytecode build embeds no platform products.

#[cfg(feature = "foundation")]
static CORE_BYTES: [u8; include_bytes!("../../kagari-core-image/core.kbc").len()] =
    *include_bytes!("../../kagari-core-image/core.kbc");

/// One address across codegen units and consumers of the image table.
#[cfg(feature = "foundation")]
pub const CORE: &[u8] = &CORE_BYTES;

/// Available module suppliers, in build dependency order.
pub static IMAGES: &[(&str, &[u8])] = &[
    #[cfg(feature = "foundation")]
    ("core", CORE),
    #[cfg(feature = "collections")]
    (
        "collections",
        include_bytes!("../../kagari-stdlib/image/collections.kbc"),
    ),
    #[cfg(feature = "math")]
    ("math", include_bytes!("../../kagari-stdlib/image/math.kbc")),
    #[cfg(feature = "json")]
    ("json", include_bytes!("../../kagari-stdlib/image/json.kbc")),
    #[cfg(feature = "random")]
    (
        "random",
        include_bytes!("../../kagari-stdlib/image/random.kbc"),
    ),
    #[cfg(feature = "debug")]
    (
        "debug",
        include_bytes!("../../kagari-stdlib/image/debug.kbc"),
    ),
    #[cfg(feature = "log")]
    ("log", include_bytes!("../../kagari-stdlib/image/log.kbc")),
    #[cfg(feature = "io")]
    ("io", include_bytes!("../../kagari-stdlib/image/io.kbc")),
    #[cfg(feature = "time")]
    ("time", include_bytes!("../../kagari-stdlib/image/time.kbc")),
    #[cfg(feature = "bytes")]
    (
        "bytes",
        include_bytes!("../../kagari-stdlib/image/bytes.kbc"),
    ),
    #[cfg(feature = "digest")]
    (
        "digest",
        include_bytes!("../../kagari-stdlib/image/digest.kbc"),
    ),
];
