//! Core library for the **`woof`** Luau package manager.
//!
//! Designed to be embedded directly by build/check orchestrators such as Sergeant as well as
//! driven by the `woof` CLI binary.

pub mod archive;
pub mod emit;
pub mod error;
pub mod fetch;
pub mod hash;
pub mod link;
pub mod lint;
pub mod lockfile;
pub mod manifest;
pub mod ops;
pub mod pack;
pub mod resolve;
pub mod store;

pub use error::{Result, WoofError};
pub use link::LinkMode;
pub use manifest::{Manifest, PackageKind, TargetRuntime};
pub use store::Store;
