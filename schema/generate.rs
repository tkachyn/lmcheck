//! Prints the schema of the report, or of the explanation with the argument `why`.
//!
//! Usage: `cargo run -p lmcheck-core --example schema > schema/report.v1.json`
//! and `cargo run -p lmcheck-core --example schema why > schema/why.v1.json`

fn main() {
    let is_why = std::env::args().nth(1).is_some_and(|name| name == "why");
    println!("{:#}", if is_why { lmcheck_core::explanation_schema() } else { lmcheck_core::report_schema() });
}
