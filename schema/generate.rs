//! Prints the schema of the report.
//!
//! Usage: `cargo run -p lmcheck-core --example schema > schema/report.v1.json`

fn main() {
    println!("{:#}", lmcheck_core::report_schema());
}
