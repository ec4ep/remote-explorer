#![cfg(test)]
#[test]
fn filesystem_profiles_cannot_be_forged_or_substituted() {
    let test = trybuild::TestCases::new();
    test.pass("tests/ui/valid_profile.rs");
    test.compile_fail("tests/ui/wrong_profile.rs");
    test.compile_fail("tests/ui/forged_profile.rs");
}
