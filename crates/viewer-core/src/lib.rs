//! Lumen pure-Rust media core library (zero UI dependencies).

pub mod cache;
pub mod decode;
pub mod engine;
pub mod ingest;
pub mod logging;
pub mod metadata;
pub mod model;
pub mod paths;
pub mod store;
pub mod video;
pub mod worker;

pub use engine::{CoreCommand, CoreEvent, CoreEngine};
pub use model::*;
pub use paths::LumenPaths;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
