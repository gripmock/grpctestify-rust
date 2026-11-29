use crate::parser::{self, AssertionExpr, BinaryOp, SectionType};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutant {
    pub id: String,
    pub source_path: String,
    pub line: usize,
    pub column: usize,
    pub operator: String,
    pub replacement: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationOutcome {
    Killed(String),
    Survived,
    TimedOut,
    Invalid(String),
    NotRun,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationResult {
    pub mutant: Mutant,
    pub outcome: MutationOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationReport {
    pub results: Vec<MutationResult>,
}

impl MutationReport {
    pub fn new(results: Vec<MutationResult>) -> Self {
        Self { results }
    }

    pub fn counts(&self) -> (usize, usize, usize, usize, usize) {
        let mut counts = (0, 0, 0, 0, 0);
        for result in &self.results {
            match &result.outcome {
                MutationOutcome::Killed(_) => counts.0 += 1,
                MutationOutcome::Survived => counts.1 += 1,
                MutationOutcome::TimedOut => counts.2 += 1,
                MutationOutcome::Invalid(_) => counts.3 += 1,
                MutationOutcome::NotRun => counts.4 += 1,
            }
        }
        counts
    }

    pub fn score_inputs(&self) -> (usize, usize) {
        let (killed, survived, _, _, _) = self.counts();
        (killed, killed + survived)
    }

    pub fn score(&self) -> Option<f64> {
        let (killed, denominator) = self.score_inputs();
        (denominator > 0).then(|| killed as f64 / denominator as f64)
    }
}

pub fn generate_mutants(source: &str, source_path: &str) -> anyhow::Result<Vec<Mutant>> {
    let document = parser::parse_gctf_from_str(source, source_path)?;
    let line_offsets = parser::line_start_byte_offsets(source);
    let mut mutants = Vec::new();

    for step in document.iter_chain() {
        for section in &step.sections {
            if section.section_type != SectionType::Asserts {
                continue;
            }

            let header_line = source[..section.span.start_byte]
                .bytes()
                .filter(|byte| *byte == b'\n')
                .count();
            for (line_index, line) in section.raw_content.lines().enumerate() {
                let expression = line.trim();
                let leading_whitespace = line.len() - line.trim_start().len();
                let ast = parser::parse_assertion(expression);
                let Some(line_offset) = line_offsets.get(header_line + line_index + 1) else {
                    continue;
                };
                let mut operators = Vec::new();
                collect_comparison_operators(&ast, &mut operators);

                for (range, operator, replacement) in operators {
                    let start = line_offset + leading_whitespace + range.start;
                    let end = line_offset + leading_whitespace + range.end;
                    let column = leading_whitespace + range.start + 1;
                    let mut mutated_source = source.to_string();
                    mutated_source.replace_range(start..end, replacement);
                    mutants.push(Mutant {
                        id: format!(
                            "{source_path}:{}:{column}:{operator}>{replacement}",
                            header_line + line_index + 2
                        ),
                        source_path: source_path.to_string(),
                        line: header_line + line_index + 2,
                        column,
                        operator: operator.to_string(),
                        replacement: replacement.to_string(),
                        source: mutated_source,
                    });
                }
            }
        }
    }

    Ok(mutants)
}

fn collect_comparison_operators(
    expression: &AssertionExpr,
    operators: &mut Vec<(std::ops::Range<usize>, &'static str, &'static str)>,
) {
    match expression {
        AssertionExpr::Binary {
            op,
            operator_byte_range: Some(range),
            left,
            right,
        } => {
            if let Some(replacement) = comparison_replacement(*op) {
                operators.push((range.start..range.end, op.as_str(), replacement));
            }
            collect_comparison_operators(left, operators);
            collect_comparison_operators(right, operators);
        }
        AssertionExpr::Binary { left, right, .. }
        | AssertionExpr::And { left, right }
        | AssertionExpr::Or { left, right }
        | AssertionExpr::Xor { left, right } => {
            collect_comparison_operators(left, operators);
            collect_comparison_operators(right, operators);
        }
        AssertionExpr::Not(inner) | AssertionExpr::NotNot(inner) | AssertionExpr::Paren(inner) => {
            collect_comparison_operators(inner, operators)
        }
        AssertionExpr::IfThenElse {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_comparison_operators(condition, operators);
            collect_comparison_operators(then_branch, operators);
            collect_comparison_operators(else_branch, operators);
        }
        AssertionExpr::Atom(_) | AssertionExpr::Raw(_) => {}
    }
}

fn comparison_replacement(operator: BinaryOp) -> Option<&'static str> {
    match operator {
        BinaryOp::Eq => Some("!="),
        BinaryOp::Ne => Some("=="),
        BinaryOp::Gt => Some(">="),
        BinaryOp::Ge => Some(">"),
        BinaryOp::Lt => Some("<="),
        BinaryOp::Le => Some("<"),
        BinaryOp::Contains | BinaryOp::Matches | BinaryOp::StartsWith | BinaryOp::EndsWith => None,
    }
}
