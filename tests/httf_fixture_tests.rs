use grpctestify::parser::{parse_gctf_from_str, validate_document_chain};
use std::fs;
use std::path::Path;

#[test]
fn httf_spec_fixtures_parse_and_validate() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/httf");
    let mut fixtures = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "httf")
        })
        .collect::<Vec<_>>();
    fixtures.sort();

    assert!(!fixtures.is_empty());
    for path in fixtures {
        let source = fs::read_to_string(&path).unwrap();
        let document = parse_gctf_from_str(&source, path.to_str().unwrap()).unwrap();
        let errors = validate_document_chain(&document).unwrap();
        assert!(errors.is_empty(), "{}: {errors:?}", path.display());
    }
}
