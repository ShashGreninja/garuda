//! Proves the scratch crate links against the engine.
#[test]
fn parses_the_readme_example() {
    let json = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../pipeline-outputs/valid/pay.json")).unwrap();
    assert!(policy_engine::input::parse_full(&json).is_ok());
}
