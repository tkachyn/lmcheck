//! Finds faults in a local model server setup. This library never prints and never exits the process.

mod text;

pub use text::clean;

/// Version of this tool, as written in every report.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
