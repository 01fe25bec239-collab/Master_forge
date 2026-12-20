#![forbid(unsafe_code)]
//! Write designs in Rust. A thin layer over the builder of `mf-client`.

pub mod air {
    pub mod sdk {
        pub use mf_client::builder::*;
    }
}
