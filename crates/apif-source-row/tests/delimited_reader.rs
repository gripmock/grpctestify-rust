use apif_source_row::{DelimitedReader, SourceReader};
use std::io::{BufReader, Cursor};

fn reader(data: &str) -> BufReader<Cursor<&str>> {
    BufReader::new(Cursor::new(data))
}

#[test]
fn csv_uses_the_requested_delimiter_and_tracks_row_span() {
    let mut reader = DelimitedReader::csv(reader("id;name\n1;Alice\n"), b';').unwrap();

    assert_eq!(reader.headers(), &["id", "name"]);
    assert_eq!(
        reader.next_row().unwrap().unwrap().get("name"),
        Some("Alice")
    );
    assert!(reader.last_row_span().is_some());
}

#[test]
fn tsv_uses_tabs_and_tracks_row_span() {
    let mut reader = DelimitedReader::tsv(reader("id\tname\n1\tAlice\n")).unwrap();

    assert_eq!(reader.headers(), &["id", "name"]);
    assert_eq!(
        reader.next_row().unwrap().unwrap().get("name"),
        Some("Alice")
    );
    assert!(reader.last_row_span().is_some());
}

#[test]
fn empty_file_errors_keep_the_format_name() {
    let csv = DelimitedReader::csv(reader(""), b',')
        .err()
        .unwrap()
        .to_string();
    let tsv = DelimitedReader::tsv(reader("")).err().unwrap().to_string();

    assert!(csv.ends_with(": csv"));
    assert!(tsv.ends_with(": tsv"));
}

#[test]
fn row_parse_errors_keep_the_format_label() {
    let csv = b"id,name\n1,\xff\n";
    let tsv = b"id\tname\n1\t\xff\n";
    let mut csv = DelimitedReader::csv(BufReader::new(Cursor::new(&csv[..])), b',').unwrap();
    let mut tsv = DelimitedReader::tsv(BufReader::new(Cursor::new(&tsv[..]))).unwrap();

    assert!(
        csv.next_row()
            .unwrap_err()
            .to_string()
            .starts_with("CSV error at row 2:")
    );
    assert!(
        tsv.next_row()
            .unwrap_err()
            .to_string()
            .starts_with("TSV error at row 2:")
    );
}

#[test]
fn seekable_csv_and_tsv_reset_to_the_first_data_row() {
    let mut csv = DelimitedReader::csv_seekable(reader("id,name\n1,Alice\n2,Bob\n"), b',').unwrap();
    let mut tsv = DelimitedReader::tsv_seekable(reader("id\tname\n1\tAlice\n2\tBob\n")).unwrap();

    for reader in [&mut csv as &mut dyn SourceReader, &mut tsv] {
        assert!(reader.supports_reset());
        assert_eq!(reader.next_row().unwrap().unwrap().get("id"), Some("1"));
        assert_eq!(reader.next_row().unwrap().unwrap().get("id"), Some("2"));
        reader.reset().unwrap();
        assert_eq!(reader.next_row().unwrap().unwrap().get("id"), Some("1"));
    }
}
