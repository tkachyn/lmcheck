//! Prints the schema of the report, or of the explanation with the argument `why`.
//!
//! Usage: `cargo run -p culp-core --example schema > schema/report.v1.json`
//! and `cargo run -p culp-core --example schema why > schema/why.v1.json`

fn main() {
    let is_why = std::env::args().nth(1).is_some_and(|name| name == "why");
    println!("{:#}", if is_why { culp_core::explanation_schema() } else { culp_core::report_schema() });
}
