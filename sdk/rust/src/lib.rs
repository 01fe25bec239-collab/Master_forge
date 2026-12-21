#![forbid(unsafe_code)]
//! Write designs in Rust. A thin layer over the builder of `mf-client`.
//! The reply’s `test_form` is test only, until air-se/3. Never store it or use it as an identity.

pub mod air {
    pub mod sdk {
        pub use mf_client::builder::*;
    }
}
