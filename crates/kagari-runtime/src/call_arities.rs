//! Expand one adapter per nonempty prefix of the SDK argument list.
//! Receivers, contexts and completion endpoints belong to the adapter.
//! Each row supplies the slot, carrier, conversion kind, local and async helper.

macro_rules! call_arities {
    ($emit:ident) => {
        call_arities!(@next $emit []
            0 P0 K0 p0 prepare_1,
            1 P1 K1 p1 prepare_2,
            2 P2 K2 p2 prepare_3,
            3 P3 K3 p3 prepare_4,
            4 P4 K4 p4 prepare_5,
            5 P5 K5 p5 prepare_6,
            6 P6 K6 p6 prepare_7,
            7 P7 K7 p7 prepare_8,
            8 P8 K8 p8 prepare_9,
            9 P9 K9 p9 prepare_10,
            10 P10 K10 p10 prepare_11,
            11 P11 K11 p11 prepare_12,
            12 P12 K12 p12 prepare_13,
            13 P13 K13 p13 prepare_14,
            14 P14 K14 p14 prepare_15,
            15 P15 K15 p15 prepare_16,
        );
    };
    (@next $emit:ident [$($prefix:tt)*]) => {};
    (@next $emit:ident [$($prefix:tt)*] $i:literal $ty:ident $kind:ident $arg:ident $prepare:ident, $($rest:tt)*) => {
        $emit!($i, $prepare; $($prefix)* $i $ty $kind $arg);
        call_arities!(@next $emit [$($prefix)* $i $ty $kind $arg,] $($rest)*);
    };
}
