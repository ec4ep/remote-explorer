#![cfg(test)]

#[test]
fn type_boundaries_have_precise_compiler_diagnostics() {
    let cases = trybuild::TestCases::new();
    cases.pass("tests/ui/valid_contracts.rs");
    cases.compile_fail("tests/ui/type_boundaries.rs");
    cases.compile_fail("tests/ui/peer_raw_conversion.rs");
}
