use std::iter::Peekable;
use std::str::CharIndices;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommentRules {
    pub hash: bool,
    pub slash_slash: bool,
    pub block: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextState {
    InCode,
    InString,
    InComment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScannedChar {
    pub position: usize,
    pub char_position: usize,
    pub ch: char,
    pub state: TextState,
    pub bracket_depth: usize,
    pub string_end: bool,
}

pub struct TextScanner<'a> {
    chars: Peekable<CharIndices<'a>>,
    rules: CommentRules,
    quote: Option<char>,
    escaped: bool,
    single_quotes: bool,
    line_comment: bool,
    block_comment: bool,
    block_star: bool,
    bracket_depth: usize,
    char_position: usize,
}

impl<'a> TextScanner<'a> {
    pub fn new(input: &'a str, rules: CommentRules) -> Self {
        Self::with_initial_depth(input, rules, 0)
    }

    pub fn with_initial_depth(input: &'a str, rules: CommentRules, bracket_depth: usize) -> Self {
        Self {
            chars: input.char_indices().peekable(),
            rules,
            quote: None,
            escaped: false,
            single_quotes: true,
            line_comment: false,
            block_comment: false,
            block_star: false,
            bracket_depth,
            char_position: 0,
        }
    }

    pub fn with_single_quotes(mut self, enabled: bool) -> Self {
        self.single_quotes = enabled;
        self
    }
}

impl Iterator for TextScanner<'_> {
    type Item = ScannedChar;

    fn next(&mut self) -> Option<Self::Item> {
        let (position, ch) = self.chars.next()?;
        let char_position = self.char_position;
        self.char_position += 1;
        let mut string_end = false;
        let state = if self.line_comment {
            if ch == '\n' {
                self.line_comment = false;
            }
            TextState::InComment
        } else if self.block_comment {
            if self.block_star && ch == '/' {
                self.block_comment = false;
            }
            self.block_star = ch == '*';
            TextState::InComment
        } else if let Some(quote) = self.quote {
            if self.escaped {
                self.escaped = false;
            } else if ch == '\\' {
                self.escaped = true;
            } else if ch == quote {
                self.quote = None;
                string_end = true;
            }
            TextState::InString
        } else if ch == '"' || (self.single_quotes && ch == '\'') {
            self.quote = Some(ch);
            TextState::InString
        } else if (self.rules.hash && ch == '#')
            || (self.rules.slash_slash
                && ch == '/'
                && self.chars.peek().is_some_and(|(_, next)| *next == '/'))
        {
            self.line_comment = true;
            TextState::InComment
        } else if self.rules.block
            && ch == '/'
            && self.chars.peek().is_some_and(|(_, next)| *next == '*')
        {
            self.block_comment = true;
            TextState::InComment
        } else {
            match ch {
                '(' | '[' | '{' => self.bracket_depth += 1,
                ')' | ']' | '}' => self.bracket_depth = self.bracket_depth.saturating_sub(1),
                _ => {}
            }
            TextState::InCode
        };

        Some(ScannedChar {
            position,
            char_position,
            ch,
            state,
            bracket_depth: self.bracket_depth,
            string_end,
        })
    }
}
