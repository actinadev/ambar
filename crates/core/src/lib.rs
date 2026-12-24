//! Shared by the Ambar client and server. See `docs/DESIGN.md`.

pub mod chunk;
pub mod model;
pub mod paths;
pub mod rules;

pub use model::{AmbarError, Code, Result};
