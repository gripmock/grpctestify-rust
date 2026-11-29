use crate::ast::{Script, ScriptKind, Span};

#[derive(Clone, Copy)]
pub(crate) struct Line<'a> {
    pub(crate) text: &'a str,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) content_end: usize,
}

pub(crate) fn source_lines(source: &str) -> Vec<Line<'_>> {
    let mut offset = 0;
    source
        .split_inclusive('\n')
        .map(|raw| {
            let start = offset;
            offset += raw.len();
            let without_lf = raw.strip_suffix('\n').unwrap_or(raw);
            let text = without_lf.strip_suffix('\r').unwrap_or(without_lf);
            let content_end = start + text.len();
            Line {
                text,
                start,
                end: offset,
                content_end,
            }
        })
        .collect()
}

const SCRIPT_MARKERS: [(&str, ScriptKind); 4] = [
    ("< {%", ScriptKind::PreRequest),
    ("<{%", ScriptKind::PreRequest),
    ("> {%", ScriptKind::Response),
    (">{%", ScriptKind::Response),
];

pub(crate) fn script_marker_for_kind(line: &str, kind: ScriptKind) -> Option<usize> {
    SCRIPT_MARKERS
        .iter()
        .filter(|(_, marker_kind)| *marker_kind == kind)
        .filter_map(|(marker, _)| line.find(marker))
        .min()
}

pub(crate) fn script_marker(line: &str) -> Option<(ScriptKind, usize)> {
    SCRIPT_MARKERS
        .iter()
        .filter_map(|(marker, kind)| line.find(marker).map(|start| (*kind, start)))
        .min_by_key(|(_, start)| *start)
}

pub(crate) fn consume_script<'a>(
    source: &'a str,
    lines: &[Line<'a>],
    start_index: usize,
    kind: ScriptKind,
) -> (Script, usize, bool, Option<Line<'a>>) {
    let first = lines[start_index];
    let marker_start = script_marker_for_kind(first.text, kind).unwrap_or_default();
    let opening = first.text[marker_start..]
        .find("{%")
        .map_or(first.text.len(), |index| marker_start + index);
    let content_start = first.start + opening + 2;
    let mut close = first.text[opening + 2..]
        .find("%}")
        .map(|index| (opening + 2 + index, start_index));
    let mut index = start_index + 1;
    while close.is_none() && index < lines.len() {
        if let Some(close_index) = lines[index].text.find("%}") {
            close = Some((close_index, index));
        } else {
            index += 1;
        }
    }
    let (source_end, span_end, next_index, terminated, closing_line) = match close {
        Some((close_index, line_index)) => {
            let line = lines[line_index];
            let end = line.start + close_index;
            (
                end,
                end + 2,
                line_index + 1,
                true,
                Some((line, close_index + 2)),
            )
        }
        None => (source.len(), source.len(), lines.len(), false, None),
    };
    let script_source = source
        .get(content_start..source_end)
        .unwrap_or_default()
        .trim()
        .to_string();
    let remainder = closing_line.and_then(|(line, remainder_start)| {
        let remainder = &line.text[remainder_start..];
        let leading = remainder.len() - remainder.trim_start().len();
        let text = &remainder[leading..];
        (!text.is_empty()).then_some(Line {
            text,
            start: line.start + remainder_start + leading,
            end: line.end,
            content_end: line.content_end,
        })
    });

    (
        Script {
            kind,
            source: script_source,
            source_is_file: false,
            span: Span {
                start: first.start + marker_start,
                end: span_end,
            },
        },
        next_index,
        terminated,
        remainder,
    )
}
