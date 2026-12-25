//! ontology가 받는 옵션 목록이다. 읽는 규칙은 `gocompat::flags`에 있다.

pub use gocompat::flags::*;

/// ontology가 받는 옵션들이다.
pub const DEFS: &[Def] = &[
    Def {
        name: "s",
        is_bool: false,
    },
    Def {
        name: "d",
        is_bool: false,
    },
    Def {
        name: "C",
        is_bool: false,
    },
    Def {
        name: "json",
        is_bool: true,
    },
    Def {
        name: "sum",
        is_bool: true,
    },
    Def {
        name: "wide",
        is_bool: true,
    },
    Def {
        name: "share",
        is_bool: true,
    },
    Def {
        name: "ratio",
        is_bool: false,
    },
    Def {
        name: "delta",
        is_bool: true,
    },
    Def {
        name: "csv",
        is_bool: true,
    },
    Def {
        name: "fail",
        is_bool: true,
    },
    Def {
        name: "stat",
        is_bool: false,
    },
];
