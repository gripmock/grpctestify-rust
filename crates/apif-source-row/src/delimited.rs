use crate::{SourceReader, SourceRow, span_of, strip_bom};
use anyhow::Result;
use apif_source_error::SourceError;
use std::io::{BufReader, Read, Seek};

type Rewind<R> = Box<dyn Fn(&mut csv::Reader<BufReader<R>>) -> Result<()> + Send>;

#[derive(Clone, Copy)]
enum Format {
    Csv(u8),
    Tsv,
}

impl Format {
    fn delimiter(self) -> u8 {
        match self {
            Self::Csv(delimiter) => delimiter,
            Self::Tsv => b'\t',
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Csv(_) => "csv",
            Self::Tsv => "tsv",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Csv(_) => "CSV",
            Self::Tsv => "TSV",
        }
    }
}

pub struct DelimitedReader<R> {
    reader: csv::Reader<BufReader<R>>,
    headers: std::sync::Arc<[String]>,
    row_number: usize,
    finished: bool,
    rewind: Option<Rewind<R>>,
    record: csv::StringRecord,
    last_span: Option<(u64, u32)>,
    format: Format,
}

impl<R: Read> DelimitedReader<R> {
    pub fn csv(reader: BufReader<R>, delimiter: u8) -> Result<Self> {
        Self::new(reader, Format::Csv(delimiter))
    }

    pub fn tsv(reader: BufReader<R>) -> Result<Self> {
        Self::new(reader, Format::Tsv)
    }

    fn new(reader: BufReader<R>, format: Format) -> Result<Self> {
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(format.delimiter())
            .comment(Some(b'#'))
            .has_headers(true)
            .flexible(false)
            .from_reader(reader);

        let headers = reader
            .headers()
            .map_err(|e| anyhow::anyhow!("failed to read {} header: {e}", format.label()))?
            .iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let mut headers = headers;
        if let Some(first) = headers.first_mut() {
            strip_bom(first);
        }

        if headers.is_empty() {
            return Err(SourceError::EmptyFile(format.name().into()).into());
        }

        let mut seen = std::collections::HashSet::new();
        for col in &headers {
            if !seen.insert(col.as_str()) {
                return Err(SourceError::DuplicateColumn(col.clone()).into());
            }
        }

        Ok(Self {
            reader,
            headers: headers.into(),
            row_number: 1,
            finished: false,
            rewind: None,
            record: csv::StringRecord::new(),
            last_span: None,
            format,
        })
    }
}

impl<R: Read + Seek + Send> DelimitedReader<R> {
    pub fn csv_seekable(reader: BufReader<R>, delimiter: u8) -> Result<Self> {
        Self::new_seekable(reader, Format::Csv(delimiter))
    }

    pub fn tsv_seekable(reader: BufReader<R>) -> Result<Self> {
        Self::new_seekable(reader, Format::Tsv)
    }

    fn new_seekable(reader: BufReader<R>, format: Format) -> Result<Self> {
        let mut this = Self::new(reader, format)?;
        let start = this.reader.position().clone();
        this.rewind = Some(Box::new(move |reader| {
            reader
                .seek(start.clone())
                .map_err(|e| anyhow::anyhow!("failed to rewind {} reader: {e}", format.label()))
        }));
        Ok(this)
    }
}

impl<R: Read + Send> SourceReader for DelimitedReader<R> {
    fn last_row_span(&self) -> Option<(u64, u32)> {
        self.last_span
    }

    fn next_row(&mut self) -> Result<Option<SourceRow>> {
        if self.finished {
            return Ok(None);
        }

        let has_row = self.reader.read_record(&mut self.record).map_err(|e| {
            anyhow::anyhow!(
                "{} error at row {}: {e}",
                self.format.label(),
                self.row_number + 1
            )
        })?;

        if has_row {
            self.row_number += 1;
            self.last_span = span_of(self.record.position(), self.reader.position());
            let values: Vec<String> = self.record.iter().map(str::to_string).collect();

            if values.len() != self.headers.len() {
                return Err(SourceError::FieldCountMismatch {
                    row: self.row_number,
                    fields: values.len(),
                    expected: self.headers.len(),
                }
                .into());
            }

            return Ok(Some(SourceRow::with_columns(
                std::sync::Arc::clone(&self.headers),
                values,
            )));
        }

        self.finished = true;
        Ok(None)
    }

    fn headers(&self) -> &[String] {
        &self.headers
    }

    fn supports_reset(&self) -> bool {
        self.rewind.is_some()
    }

    fn reset(&mut self) -> Result<()> {
        let Some(rewind) = self.rewind.as_ref() else {
            return Ok(());
        };
        rewind(&mut self.reader)?;
        self.row_number = 1;
        self.finished = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn cursor(data: &str) -> BufReader<Cursor<&str>> {
        BufReader::new(Cursor::new(data))
    }

    #[test]
    fn csv_reads_quoted_rows() {
        let mut reader =
            DelimitedReader::csv(cursor("id,name\n1,\"Smith, John\"\n"), b',').unwrap();
        let row = reader.next_row().unwrap().unwrap();

        assert_eq!(reader.headers(), &["id", "name"]);
        assert_eq!(row.get("name"), Some("Smith, John"));
    }

    #[test]
    fn csv_skips_comments_and_blank_lines() {
        let mut reader =
            DelimitedReader::csv(cursor("id,val\n# comment\n\n1,hello\n\n2,world\n"), b',')
                .unwrap();

        assert_eq!(
            reader.next_row().unwrap().unwrap().get("val"),
            Some("hello")
        );
        assert_eq!(
            reader.next_row().unwrap().unwrap().get("val"),
            Some("world")
        );
        assert!(reader.next_row().unwrap().is_none());
    }

    #[test]
    fn tsv_skips_comments_and_blank_lines() {
        let mut reader =
            DelimitedReader::tsv(cursor("id\tval\n# comment\n\n1\thello\n\n2\tworld\n")).unwrap();

        assert_eq!(
            reader.next_row().unwrap().unwrap().get("val"),
            Some("hello")
        );
        assert_eq!(
            reader.next_row().unwrap().unwrap().get("val"),
            Some("world")
        );
        assert!(reader.next_row().unwrap().is_none());
    }

    #[test]
    fn empty_files_and_duplicate_columns_error_for_both_formats() {
        assert!(DelimitedReader::csv(cursor(""), b',').is_err());
        assert!(DelimitedReader::tsv(cursor("")).is_err());
        assert!(DelimitedReader::csv(cursor("id,id\n"), b',').is_err());
        assert!(DelimitedReader::tsv(cursor("id\tid\n")).is_err());
    }

    #[test]
    fn field_count_mismatch_errors_for_both_formats() {
        let mut csv = DelimitedReader::csv(cursor("id,name\n1,Alice,extra\n"), b',').unwrap();
        let mut tsv = DelimitedReader::tsv(cursor("id\tname\n1\tAlice\textra\n")).unwrap();

        assert!(csv.next_row().is_err());
        assert!(tsv.next_row().is_err());
    }

    #[test]
    fn custom_csv_delimiter() {
        let mut reader = DelimitedReader::csv(cursor("id;name;age\n1;Alice;30\n"), b';').unwrap();

        assert_eq!(
            reader.next_row().unwrap().unwrap().get("name"),
            Some("Alice")
        );
    }

    #[test]
    fn non_seekable_reader_does_not_claim_reset() {
        let reader = DelimitedReader::csv(cursor("id,name\n1,Alice\n"), b',').unwrap();

        assert!(!reader.supports_reset());
    }
}
