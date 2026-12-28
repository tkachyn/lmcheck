//! Prints the schema of the report, of the explanation with the argument `why`, or of a tested idea with `try`.
//!
//! Usage: `cargo run -p culp-core --example schema > schema/report.v1.json`,
//! `cargo run -p culp-core --example schema why > schema/why.v1.json`
//! and `cargo run -p culp-core --example schema try > schema/try.v1.json`

fn main() {
    let name = std::env::args().nth(1).unwrap_or_default();
    let schema = match name.as_str() {
        "why" => culp_core::explanation_schema(),
        "try" => culp_core::attempt_schema(),
        _ => culp_core::report_schema(),
    };
    println!("{schema:#}");
}
