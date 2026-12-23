//! Validity check for Python expressions, matching `ast.parse(text, mode="eval")`.
//!
//! `config_helper::inspect_config` only needs to know whether a filter is
//! syntactically valid Python, exactly like the Python original which calls
//! `ast.parse`. This module implements the expression grammar and the parts of
//! CPython's tokenizer that change what is accepted: indentation, logical
//! newlines, implicit line joining, number and string literals, and f-strings.
//! It is deliberately a recognizer: no AST is built and nothing is evaluated.

/// Report whether `text` parses as a single Python expression.
pub(crate) fn is_valid_expression(text: &str) -> bool {
    if text.contains('\0') {
        return false;
    }
    let Ok(tokens) = tokenize(text) else {
        return false;
    };
    if maximum_nesting(&tokens) > 512 {
        return false;
    }
    Parser {
        tokens,
        pos: 0,
        depth: 0,
    }
    .parse_eval()
    .is_ok()
}

fn maximum_nesting(tokens: &[Token]) -> usize {
    let mut depth = 0usize;
    let mut maximum = 0usize;
    for token in tokens {
        if matches!(token, Token::Op(op) if matches!(op.as_str(), "(" | "[" | "{")) {
            depth += 1;
            maximum = maximum.max(depth);
        } else if matches!(token, Token::Op(op) if matches!(op.as_str(), ")" | "]" | "}")) {
            depth = depth.saturating_sub(1);
        }
    }
    maximum
}

// ---------------------------------------------------------------------------
// Tokens
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Name(String),
    Number,
    Text,
    Bytes,
    Op(String),
    Newline,
    End,
}

impl Token {
    fn op(&self, expected: &str) -> bool {
        matches!(self, Token::Op(op) if op == expected)
    }

    fn name(&self, expected: &str) -> bool {
        matches!(self, Token::Name(name) if name == expected)
    }
}

const KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

fn is_keyword(word: &str) -> bool {
    KEYWORDS.contains(&word)
}

fn is_identifier_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_identifier_continue(c: char) -> bool {
    c == '_'
        || c.is_alphanumeric()
        || matches!(c as u32,
            0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

fn is_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}

fn is_octal(c: char) -> bool {
    matches!(c, '0'..='7')
}

fn is_binary(c: char) -> bool {
    matches!(c, '0' | '1')
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

struct Tokenizer {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
    line_has_content: bool,
    tokens: Vec<Token>,
}

fn tokenize(text: &str) -> Result<Vec<Token>, ()> {
    let mut tokenizer = Tokenizer {
        chars: text.chars().collect(),
        pos: 0,
        depth: 0,
        line_has_content: false,
        tokens: Vec::new(),
    };
    tokenizer.run()?;
    Ok(tokenizer.tokens)
}

impl Tokenizer {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn run(&mut self) -> Result<(), ()> {
        while self.pos < self.chars.len() {
            if self.depth == 0 && !self.line_has_content {
                let start = self.pos;
                while matches!(self.peek(), Some(' ' | '\t' | '\u{0c}')) {
                    self.pos += 1;
                }
                match self.peek() {
                    None => break,
                    Some('\n' | '\r') => {
                        self.consume_newline();
                        continue;
                    }
                    Some('#') => {
                        while !matches!(self.peek(), None | Some('\n' | '\r')) {
                            self.pos += 1;
                        }
                        continue;
                    }
                    Some(_) => {
                        if self.pos != start {
                            // An indented logical line is an IndentationError in
                            // eval mode.
                            return Err(());
                        }
                    }
                }
                self.line_has_content = true;
            }
            let Some(c) = self.peek() else { break };
            match c {
                ' ' | '\t' | '\u{0c}' => self.pos += 1,
                '#' => {
                    while !matches!(self.peek(), None | Some('\n' | '\r')) {
                        self.pos += 1;
                    }
                }
                '\\' => {
                    self.pos += 1;
                    match self.peek() {
                        Some('\n' | '\r') => {
                            self.consume_newline();
                        }
                        _ => return Err(()),
                    }
                }
                '\n' | '\r' => {
                    self.consume_newline();
                    if self.depth == 0 {
                        self.tokens.push(Token::Newline);
                        self.line_has_content = false;
                    }
                }
                '\'' | '"' => {
                    self.scan_string("", c)?;
                    self.line_has_content = true;
                }
                '0'..='9' => {
                    self.scan_number()?;
                    self.line_has_content = true;
                }
                '.' => {
                    if self.peek_at(1).is_some_and(|next| next.is_ascii_digit()) {
                        self.scan_number()?;
                    } else {
                        self.scan_op()?;
                    }
                    self.line_has_content = true;
                }
                _ if is_identifier_start(c) => {
                    if !self.try_scan_string_prefix()? {
                        self.scan_name();
                    }
                    self.line_has_content = true;
                }
                _ => {
                    self.scan_op()?;
                    self.line_has_content = true;
                }
            }
        }
        if self.line_has_content && self.depth == 0 {
            self.tokens.push(Token::Newline);
        }
        self.tokens.push(Token::End);
        Ok(())
    }

    fn consume_newline(&mut self) {
        if self.peek() == Some('\r') {
            self.pos += 1;
            if self.peek() == Some('\n') {
                self.pos += 1;
            }
        } else {
            self.pos += 1;
        }
    }

    fn scan_name(&mut self) {
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if name.is_empty() {
                if !is_identifier_start(c) {
                    break;
                }
            } else if !is_identifier_continue(c) {
                break;
            }
            name.push(c);
            self.pos += 1;
        }
        self.tokens.push(Token::Name(name));
    }

    fn try_scan_string_prefix(&mut self) -> Result<bool, ()> {
        let mut prefix_len = 0;
        for (length, allowed) in [(2, &['r', 'b', 'f'][..]), (1, &['r', 'u', 'b', 'f'][..])] {
            if self.pos + length >= self.chars.len() {
                continue;
            }
            let candidate: String = self.chars[self.pos..self.pos + length]
                .iter()
                .collect::<String>()
                .to_ascii_lowercase();
            if candidate.chars().all(|c| allowed.contains(&c))
                && matches!(self.chars[self.pos + length], '\'' | '"')
                && valid_prefix(&candidate)
            {
                prefix_len = length;
                break;
            }
        }
        if prefix_len == 0 {
            return Ok(false);
        }
        let prefix: String = self.chars[self.pos..self.pos + prefix_len]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        self.pos += prefix_len;
        let quote = match self.peek() {
            Some(quote) => quote,
            None => return Err(()),
        };
        self.scan_string(&prefix, quote)?;
        Ok(true)
    }

    fn scan_string(&mut self, prefix: &str, quote: char) -> Result<(), ()> {
        let raw = prefix.contains('r');
        let bytes = prefix.contains('b');
        let formatted = prefix.contains('f');
        self.pos += 1; // opening quote
        let triple = self.peek() == Some(quote) && self.peek_at(1) == Some(quote);
        if triple {
            self.pos += 2;
        }
        let content_start = self.pos;
        loop {
            let Some(c) = self.peek() else {
                return Err(());
            };
            if c == '\\' {
                self.pos += 1;
                let Some(next) = self.peek() else {
                    return Err(());
                };
                if next == '\n' || next == '\r' {
                    self.consume_newline();
                } else {
                    self.pos += 1;
                }
                continue;
            }
            if c == quote {
                if triple {
                    if self.peek_at(1) == Some(quote) && self.peek_at(2) == Some(quote) {
                        let content_end = self.pos;
                        self.pos += 3;
                        self.validate_string_content(
                            &self.chars[content_start..content_end],
                            raw,
                            bytes,
                            formatted,
                        )?;
                        self.tokens
                            .push(if bytes { Token::Bytes } else { Token::Text });
                        return Ok(());
                    }
                    self.pos += 1;
                } else {
                    let content_end = self.pos;
                    self.pos += 1;
                    self.validate_string_content(
                        &self.chars[content_start..content_end],
                        raw,
                        bytes,
                        formatted,
                    )?;
                    self.tokens
                        .push(if bytes { Token::Bytes } else { Token::Text });
                    return Ok(());
                }
            } else if (c == '\n' || c == '\r') && !triple {
                return Err(());
            } else {
                self.pos += 1;
            }
        }
    }

    fn validate_string_content(
        &self,
        content: &[char],
        raw: bool,
        bytes: bool,
        formatted: bool,
    ) -> Result<(), ()> {
        if !raw {
            let mut index = 0;
            while index < content.len() {
                if content[index] != '\\' {
                    index += 1;
                    continue;
                }
                index += 1;
                let Some(&escape) = content.get(index) else {
                    return Err(());
                };
                index += 1;
                match escape {
                    'x' => {
                        index = require_hex(content, index, 2)?;
                    }
                    'u' if !bytes => {
                        index = require_hex(content, index, 4)?;
                    }
                    'U' if !bytes => {
                        let (next, value) = hex_value(content, index, 8)?;
                        // CPython's unicodeescape decoder rejects code points
                        // outside the Unicode range; surrogates are allowed in
                        // source text.
                        if value > 0x10FFFF {
                            return Err(());
                        }
                        index = next;
                    }
                    'N' if !bytes => {
                        // Named escapes need the Unicode name table, which is
                        // not embedded here. Rejecting the literal is safer
                        // than accepting a name that does not exist (the
                        // feature-logic evaluator makes the same choice).
                        return Err(());
                    }
                    '0'..='7' => {
                        let mut count = 0;
                        while count < 2 && content.get(index).is_some_and(|c| is_octal(*c)) {
                            index += 1;
                            count += 1;
                        }
                    }
                    '\n' | '\r' => {}
                    _ => {}
                }
            }
        }
        if formatted {
            validate_fstring(content)?;
        }
        Ok(())
    }

    fn scan_number(&mut self) -> Result<(), ()> {
        let start = self.pos;
        let first = self.peek().ok_or(())?;
        if first == '0'
            && let Some(marker) = self.peek_at(1)
        {
            let base: Option<fn(char) -> bool> = match marker {
                'x' | 'X' => Some(is_hex),
                'o' | 'O' => Some(is_octal),
                'b' | 'B' => Some(is_binary),
                _ => None,
            };
            if let Some(valid_digit) = base {
                self.pos += 2;
                let mut digits = 0;
                let mut last_underscore = false;
                let mut initial_underscore = true;
                while let Some(c) = self.peek() {
                    if c == '_' {
                        if last_underscore || (digits == 0 && !initial_underscore) {
                            return Err(());
                        }
                        last_underscore = true;
                        initial_underscore = false;
                        self.pos += 1;
                    } else if valid_digit(c) {
                        digits += 1;
                        last_underscore = false;
                        initial_underscore = false;
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if digits == 0 || last_underscore {
                    return Err(());
                }
                self.tokens.push(Token::Number);
                return Ok(());
            }
        }
        if first != '.' {
            self.scan_digits()?;
            let integer_end = self.pos;
            let text: String = self.chars[start..integer_end]
                .iter()
                .filter(|c| **c != '_')
                .collect();
            if text.len() > 1
                && text.starts_with('0')
                && text[1..].chars().all(|c| c.is_ascii_digit())
            {
                // Leading zeros are only valid for the number zero itself.
                if text.chars().any(|c| c != '0') {
                    return Err(());
                }
            }
        }
        if self.peek() == Some('.') {
            self.pos += 1;
            self.scan_digits()?;
        }
        let exponent_digits = if matches!(self.peek(), Some('e' | 'E')) {
            let after_marker = usize::from(matches!(self.peek_at(1), Some('+' | '-')));
            self.peek_at(1 + after_marker)
                .is_some_and(|c| c.is_ascii_digit())
        } else {
            false
        };
        if exponent_digits {
            self.pos += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.pos += 1;
            }
            if self.scan_digits()? == 0 {
                return Err(());
            }
        }
        if matches!(self.peek(), Some('j' | 'J')) {
            self.pos += 1;
        }
        self.tokens.push(Token::Number);
        Ok(())
    }

    fn scan_digits(&mut self) -> Result<usize, ()> {
        let mut digits = 0;
        let mut last_underscore = false;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                digits += 1;
                last_underscore = false;
                self.pos += 1;
            } else if c == '_' {
                if digits == 0 || last_underscore {
                    return Err(());
                }
                last_underscore = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if last_underscore {
            return Err(());
        }
        Ok(digits)
    }

    fn scan_op(&mut self) -> Result<(), ()> {
        const THREE: &[&str] = &["**=", "//=", ">>=", "<<=", "..."];
        const TWO: &[&str] = &[
            "**", "//", ">>", "<<", "<=", ">=", "==", "!=", ":=", "->", "+=", "-=", "*=", "/=",
            "%=", "&=", "|=", "^=", "@=",
        ];
        const ONE: &str = "+-*/%@&|^~<>()[]{},:.;=";
        let rest: String = self.chars[self.pos..].iter().take(3).collect::<String>();
        for candidate in THREE {
            if rest.starts_with(candidate) {
                self.pos += 3;
                self.tokens.push(Token::Op((*candidate).to_string()));
                return Ok(());
            }
        }
        for candidate in TWO {
            if rest.starts_with(candidate) {
                self.pos += 2;
                self.tokens.push(Token::Op((*candidate).to_string()));
                return Ok(());
            }
        }
        let c = self.peek().ok_or(())?;
        if ONE.contains(c) {
            self.pos += 1;
            self.tokens.push(Token::Op(c.to_string()));
            if matches!(c, '(' | '[' | '{') {
                self.depth += 1;
            } else if matches!(c, ')' | ']' | '}') {
                self.depth = self.depth.saturating_sub(1);
            }
            return Ok(());
        }
        Err(())
    }
}

fn valid_prefix(prefix: &str) -> bool {
    matches!(prefix, "r" | "u" | "b" | "f" | "rb" | "br" | "fr" | "rf")
}

fn require_hex(content: &[char], start: usize, count: usize) -> Result<usize, ()> {
    hex_value(content, start, count).map(|(index, _)| index)
}

/// Read `count` hex digits, returning the index after them and their value.
fn hex_value(content: &[char], start: usize, count: usize) -> Result<(usize, u32), ()> {
    let mut index = start;
    let mut value = 0u32;
    for _ in 0..count {
        match content.get(index) {
            Some(c) if is_hex(*c) => {
                value = value * 16 + c.to_digit(16).ok_or(())?;
                index += 1;
            }
            _ => return Err(()),
        }
    }
    Ok((index, value))
}

// ---------------------------------------------------------------------------
// f-strings
// ---------------------------------------------------------------------------

fn validate_fstring(content: &[char]) -> Result<(), ()> {
    let mut index = 0;
    while index < content.len() {
        match content[index] {
            '{' if content.get(index + 1) == Some(&'{') => index += 2,
            '}' if content.get(index + 1) == Some(&'}') => index += 2,
            '{' => {
                index = parse_replacement_field(content, index + 1, 0)?;
            }
            '}' => return Err(()),
            _ => index += 1,
        }
    }
    Ok(())
}

fn parse_replacement_field(content: &[char], start: usize, depth: usize) -> Result<usize, ()> {
    if depth > 8 {
        return Err(());
    }
    let mut index = start;
    let mut bracket = 0usize;
    let mut expression_end = None;
    let mut conversion = None;
    let mut spec_start = None;
    while index < content.len() {
        let c = content[index];
        match c {
            '(' | '[' | '{' => {
                bracket += 1;
                index += 1;
            }
            ')' | ']' => {
                bracket = bracket.saturating_sub(1);
                index += 1;
            }
            '}' => {
                if bracket == 0 {
                    expression_end = Some(index);
                    break;
                }
                bracket -= 1;
                index += 1;
            }
            '\'' | '"' => {
                index = skip_fstring_string(content, index)?;
            }
            '!' if bracket == 0 && content.get(index + 1) != Some(&'=') => {
                expression_end = Some(index);
                let kind = *content.get(index + 1).ok_or(())?;
                if !matches!(kind, 's' | 'r' | 'a') {
                    return Err(());
                }
                conversion = Some(kind);
                index += 2;
                if content.get(index) == Some(&':') {
                    spec_start = Some(index + 1);
                }
                break;
            }
            ':' if bracket == 0 => {
                expression_end = Some(index);
                spec_start = Some(index + 1);
                break;
            }
            _ => index += 1,
        }
    }
    let expression_end = expression_end.ok_or(())?;
    let mut expression: Vec<char> = content[start..expression_end].to_vec();
    while expression.last().is_some_and(|c| c.is_whitespace()) {
        expression.pop();
    }
    while expression.first().is_some_and(|c| c.is_whitespace()) {
        expression.remove(0);
    }
    if expression.last() == Some(&'=')
        && !matches!(
            expression.get(expression.len().wrapping_sub(2)),
            Some('=' | '!' | '<' | '>')
        )
    {
        expression.pop();
        while expression.last().is_some_and(|c| c.is_whitespace()) {
            expression.pop();
        }
    }
    if expression.is_empty() {
        return Err(());
    }
    let expression: String = expression.into_iter().collect();
    if !is_valid_expression(&expression) {
        return Err(());
    }
    if conversion.is_some() && content.get(index) != Some(&':') {
        return match content.get(index) {
            Some('}') => Ok(index + 1),
            _ => Err(()),
        };
    }
    if let Some(spec_start) = spec_start {
        let mut index = spec_start;
        while index < content.len() {
            match content[index] {
                '{' => {
                    index = parse_replacement_field(content, index + 1, depth + 1)?;
                }
                '}' => return Ok(index + 1),
                _ => index += 1,
            }
        }
        return Err(());
    }
    match content.get(index) {
        Some('}') => Ok(index + 1),
        _ => Err(()),
    }
}

fn skip_fstring_string(content: &[char], start: usize) -> Result<usize, ()> {
    let quote = content[start];
    let triple = content.get(start + 1) == Some(&quote) && content.get(start + 2) == Some(&quote);
    let mut index = start + if triple { 3 } else { 1 };
    while index < content.len() {
        let c = content[index];
        if c == '\\' {
            index += 2;
            continue;
        }
        if c == quote {
            if triple {
                if content.get(index + 1) == Some(&quote) && content.get(index + 2) == Some(&quote)
                {
                    return Ok(index + 3);
                }
                index += 1;
            } else {
                return Ok(index + 1);
            }
        } else {
            index += 1;
        }
    }
    Err(())
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// Recursion depth for grammar rules that can nest without brackets
    /// (`not not ...`, unary chains, `a if b else c if ...`, lambdas).
    depth: usize,
}

/// CPython's parser rejects pathological nesting; this bound keeps the
/// recursive-descent port from overflowing the stack first.
const MAX_PARSE_DEPTH: usize = 512;

impl Parser {
    fn enter(&mut self) -> Result<(), ()> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(());
        }
        self.depth += 1;
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }
    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::End)
    }

    fn peek_at(&self, offset: usize) -> &Token {
        self.tokens.get(self.pos + offset).unwrap_or(&Token::End)
    }

    fn advance(&mut self) {
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
    }

    fn at_op(&self, op: &str) -> bool {
        self.peek().op(op)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if self.at_op(op) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect_op(&mut self, op: &str) -> Result<(), ()> {
        if self.eat_op(op) { Ok(()) } else { Err(()) }
    }

    fn at_name(&self, name: &str) -> bool {
        self.peek().name(name)
    }

    fn eat_name(&mut self, name: &str) -> bool {
        if self.at_name(name) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect_name(&mut self, name: &str) -> Result<(), ()> {
        if self.eat_name(name) { Ok(()) } else { Err(()) }
    }

    fn expect_identifier(&mut self) -> Result<String, ()> {
        match self.peek().clone() {
            Token::Name(name) if !is_keyword(&name) => {
                self.advance();
                Ok(name)
            }
            _ => Err(()),
        }
    }

    fn parse_eval(&mut self) -> Result<(), ()> {
        while *self.peek() == Token::Newline {
            self.advance();
        }
        self.parse_testlist()?;
        while *self.peek() == Token::Newline {
            self.advance();
        }
        if *self.peek() == Token::End {
            Ok(())
        } else {
            Err(())
        }
    }

    fn parse_testlist(&mut self) -> Result<(), ()> {
        self.parse_test()?;
        while self.eat_op(",") {
            if !self.can_start_test() {
                break;
            }
            self.parse_test()?;
        }
        Ok(())
    }

    fn can_start_test(&self) -> bool {
        match self.peek() {
            Token::Name(name) => !matches!(name.as_str(), "else" | "in" | "is" | "and" | "or"),
            Token::Number | Token::Text | Token::Bytes => true,
            Token::Op(op) => matches!(op.as_str(), "(" | "[" | "{" | "+" | "-" | "~" | "..." | "*"),
            _ => false,
        }
    }

    fn parse_test(&mut self) -> Result<(), ()> {
        self.enter()?;
        let result = (|| {
            if self.at_name("lambda") {
                return self.parse_lambda();
            }
            self.parse_or_test()?;
            if self.eat_name("if") {
                self.parse_or_test()?;
                self.expect_name("else")?;
                self.parse_test()?;
            }
            Ok(())
        })();
        self.leave();
        result
    }

    fn parse_or_test(&mut self) -> Result<(), ()> {
        self.parse_and_test()?;
        while self.eat_name("or") {
            self.parse_and_test()?;
        }
        Ok(())
    }

    fn parse_and_test(&mut self) -> Result<(), ()> {
        self.parse_not_test()?;
        while self.eat_name("and") {
            self.parse_not_test()?;
        }
        Ok(())
    }

    fn parse_not_test(&mut self) -> Result<(), ()> {
        self.enter()?;
        let result = if self.eat_name("not") {
            self.parse_not_test()
        } else {
            self.parse_comparison()
        };
        self.leave();
        result
    }

    fn parse_comparison(&mut self) -> Result<(), ()> {
        self.parse_expr()?;
        loop {
            let op = match self.peek() {
                Token::Op(op) if matches!(op.as_str(), "<" | ">" | "==" | ">=" | "<=" | "!=") => {
                    op.clone()
                }
                Token::Name(name) if name == "in" => "in".to_string(),
                Token::Name(name) if name == "is" => "is".to_string(),
                Token::Name(name) if name == "not" && self.peek_at(1).name("in") => {
                    "not in".to_string()
                }
                _ => break,
            };
            if op == "not in" {
                self.advance();
                self.advance();
            } else {
                self.advance();
                if op == "is" && self.eat_name("not") {}
            }
            self.parse_expr()?;
        }
        Ok(())
    }

    fn parse_expr(&mut self) -> Result<(), ()> {
        self.parse_xor_expr()?;
        while self.eat_op("|") {
            self.parse_xor_expr()?;
        }
        Ok(())
    }

    fn parse_xor_expr(&mut self) -> Result<(), ()> {
        self.parse_and_expr()?;
        while self.eat_op("^") {
            self.parse_and_expr()?;
        }
        Ok(())
    }

    fn parse_and_expr(&mut self) -> Result<(), ()> {
        self.parse_shift_expr()?;
        while self.eat_op("&") {
            self.parse_shift_expr()?;
        }
        Ok(())
    }

    fn parse_shift_expr(&mut self) -> Result<(), ()> {
        self.parse_arith_expr()?;
        while self.at_op("<<") || self.at_op(">>") {
            self.advance();
            self.parse_arith_expr()?;
        }
        Ok(())
    }

    fn parse_arith_expr(&mut self) -> Result<(), ()> {
        self.parse_term()?;
        while self.at_op("+") || self.at_op("-") {
            self.advance();
            self.parse_term()?;
        }
        Ok(())
    }

    fn parse_term(&mut self) -> Result<(), ()> {
        self.parse_factor()?;
        while matches!(self.peek(), Token::Op(op) if matches!(op.as_str(), "*" | "@" | "/" | "%" | "//"))
        {
            self.advance();
            self.parse_factor()?;
        }
        Ok(())
    }

    fn parse_factor(&mut self) -> Result<(), ()> {
        self.enter()?;
        let result = if matches!(self.peek(), Token::Op(op) if matches!(op.as_str(), "+" | "-" | "~"))
        {
            self.advance();
            self.parse_factor()
        } else {
            self.parse_power()
        };
        self.leave();
        result
    }

    fn parse_power(&mut self) -> Result<(), ()> {
        self.parse_await_primary()?;
        if self.eat_op("**") {
            self.parse_factor()?;
        }
        Ok(())
    }

    fn parse_await_primary(&mut self) -> Result<(), ()> {
        if self.at_name("await") {
            self.advance();
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<(), ()> {
        self.parse_atom()?;
        loop {
            if self.eat_op(".") {
                self.expect_identifier()?;
            } else if self.eat_op("(") {
                self.parse_arglist()?;
            } else if self.eat_op("[") {
                self.parse_subscript_list()?;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn parse_atom(&mut self) -> Result<(), ()> {
        match self.peek().clone() {
            Token::Name(name) => {
                if matches!(name.as_str(), "True" | "False" | "None") {
                    self.advance();
                    Ok(())
                } else if is_keyword(&name) {
                    Err(())
                } else {
                    self.advance();
                    Ok(())
                }
            }
            Token::Number => {
                self.advance();
                Ok(())
            }
            Token::Text | Token::Bytes => {
                let bytes = *self.peek() == Token::Bytes;
                while matches!(self.peek(), Token::Text | Token::Bytes) {
                    if (*self.peek() == Token::Bytes) != bytes {
                        return Err(());
                    }
                    self.advance();
                }
                Ok(())
            }
            Token::Op(op) if op == "..." => {
                self.advance();
                Ok(())
            }
            Token::Op(op) if op == "(" => {
                self.advance();
                if self.eat_op(")") {
                    return Ok(());
                }
                if self.at_name("yield") {
                    self.parse_yield()?;
                    return self.expect_op(")");
                }
                let lone_star = self.parse_testlist_comp(true)?;
                if lone_star {
                    return Err(());
                }
                self.expect_op(")")
            }
            Token::Op(op) if op == "[" => {
                self.advance();
                if self.eat_op("]") {
                    return Ok(());
                }
                self.parse_testlist_comp(true)?;
                self.expect_op("]")
            }
            Token::Op(op) if op == "{" => {
                self.advance();
                if self.eat_op("}") {
                    return Ok(());
                }
                self.parse_dict_or_set()?;
                self.expect_op("}")
            }
            _ => Err(()),
        }
    }

    /// Parse `testlist_comp`. Returns true for a lone starred element in a
    /// parenthesized group, which CPython rejects after parsing.
    fn parse_testlist_comp(&mut self, allow_star: bool) -> Result<bool, ()> {
        if allow_star && self.eat_op("*") {
            self.parse_expr()?;
            if self.at_name("for") || self.at_name("async") {
                return Err(());
            }
            let mut comma = false;
            while self.eat_op(",") {
                comma = true;
                if !self.can_start_element() {
                    break;
                }
                self.parse_element(allow_star)?;
            }
            return Ok(!comma);
        }
        self.parse_named_expression()?;
        if self.at_name("for") || self.at_name("async") {
            self.parse_comp_for()?;
            return Ok(false);
        }
        while self.eat_op(",") {
            if !self.can_start_element() {
                break;
            }
            self.parse_element(allow_star)?;
        }
        Ok(false)
    }

    fn can_start_element(&self) -> bool {
        match self.peek() {
            Token::Op(op) => !matches!(op.as_str(), ")" | "]" | "}" | ","),
            Token::Newline | Token::End => false,
            _ => true,
        }
    }

    fn parse_element(&mut self, allow_star: bool) -> Result<(), ()> {
        if self.at_op("*") {
            if !allow_star {
                return Err(());
            }
            self.advance();
            self.parse_expr()?;
            return Ok(());
        }
        self.parse_named_expression()
    }

    fn parse_named_expression(&mut self) -> Result<(), ()> {
        if let Token::Name(name) = self.peek().clone()
            && !is_keyword(&name)
            && self.peek_at(1).op(":=")
        {
            self.advance();
            self.advance();
            return self.parse_test();
        }
        self.parse_test()
    }

    fn parse_dict_or_set(&mut self) -> Result<(), ()> {
        #[derive(PartialEq)]
        enum Kind {
            Unknown,
            Dict,
            Set,
        }
        let mut kind = Kind::Unknown;
        if self.eat_op("**") {
            self.parse_expr()?;
            kind = Kind::Dict;
        } else if self.eat_op("*") {
            self.parse_expr()?;
            kind = Kind::Set;
        } else {
            self.parse_test()?;
            if self.eat_op(":") {
                self.parse_test()?;
                kind = Kind::Dict;
            }
        }
        if self.at_name("for") || self.at_name("async") {
            return self.parse_comp_for();
        }
        while self.eat_op(",") {
            if self.at_op("}") {
                break;
            }
            match kind {
                Kind::Dict => {
                    if self.eat_op("**") {
                        self.parse_expr()?;
                    } else {
                        self.parse_test()?;
                        self.expect_op(":")?;
                        self.parse_test()?;
                    }
                }
                _ => {
                    if self.eat_op("*") {
                        self.parse_expr()?;
                    } else {
                        self.parse_test()?;
                    }
                }
            }
        }
        Ok(())
    }

    fn parse_comp_for(&mut self) -> Result<(), ()> {
        if self.at_name("async") {
            self.advance();
        }
        self.expect_name("for")?;
        self.parse_star_targets()?;
        self.expect_name("in")?;
        self.parse_or_test()?;
        self.parse_comp_iter()
    }

    fn parse_comp_iter(&mut self) -> Result<(), ()> {
        if self.at_name("for") || (self.at_name("async") && self.peek_at(1).name("for")) {
            self.parse_comp_for()
        } else if self.eat_name("if") {
            self.parse_or_test()?;
            self.parse_comp_iter()
        } else {
            Ok(())
        }
    }

    fn parse_star_targets(&mut self) -> Result<(), ()> {
        loop {
            self.parse_star_target()?;
            if !self.eat_op(",") {
                break;
            }
            if self.at_name("in") {
                break;
            }
        }
        Ok(())
    }

    fn parse_star_target(&mut self) -> Result<(), ()> {
        if self.eat_op("*") {
            return self.parse_star_target();
        }
        self.parse_target_atom()
    }

    fn parse_target_atom(&mut self) -> Result<(), ()> {
        match self.peek().clone() {
            Token::Name(name) if !is_keyword(&name) => {
                self.advance();
                loop {
                    if self.eat_op(".") {
                        self.expect_identifier()?;
                    } else if self.eat_op("[") {
                        self.parse_subscript_list()?;
                    } else {
                        break;
                    }
                }
                Ok(())
            }
            Token::Op(op) if op == "(" => {
                self.advance();
                if !self.at_op(")") {
                    self.parse_target_list(")")?;
                }
                self.expect_op(")")
            }
            Token::Op(op) if op == "[" => {
                self.advance();
                if !self.at_op("]") {
                    self.parse_target_list("]")?;
                }
                self.expect_op("]")
            }
            _ => Err(()),
        }
    }

    fn parse_target_list(&mut self, close: &str) -> Result<(), ()> {
        loop {
            self.parse_star_target()?;
            if !self.eat_op(",") {
                break;
            }
            if self.at_op(close) {
                break;
            }
        }
        Ok(())
    }

    fn parse_arglist(&mut self) -> Result<(), ()> {
        if self.eat_op(")") {
            return Ok(());
        }
        let mut keyword_seen = false;
        let mut double_star_seen = false;
        loop {
            if double_star_seen
                && !self.at_op("**")
                && !(matches!(self.peek(), Token::Name(name) if !is_keyword(name))
                    && self.peek_at(1).op("="))
            {
                return Err(());
            }
            let double_star = self.eat_op("**");
            if double_star || self.eat_op("*") {
                self.parse_test()?;
                double_star_seen |= double_star;
            } else if matches!(self.peek(), Token::Name(name) if !is_keyword(name))
                && self.peek_at(1).op("=")
            {
                self.advance();
                self.advance();
                self.parse_test()?;
                keyword_seen = true;
            } else {
                if keyword_seen {
                    return Err(());
                }
                self.parse_named_expression()?;
                if self.at_name("for") || self.at_name("async") {
                    self.parse_comp_for()?;
                    if !self.at_op(")") {
                        return Err(());
                    }
                    self.advance();
                    return Ok(());
                }
            }
            if !self.eat_op(",") {
                break;
            }
            if self.at_op(")") {
                break;
            }
        }
        self.expect_op(")")
    }

    fn parse_subscript_list(&mut self) -> Result<(), ()> {
        loop {
            self.parse_subscript()?;
            if !self.eat_op(",") {
                break;
            }
            if self.at_op("]") {
                break;
            }
        }
        self.expect_op("]")
    }

    fn parse_subscript(&mut self) -> Result<(), ()> {
        if self.eat_op("*") {
            return self.parse_expr();
        }
        if self.eat_op(":") {
            if self.can_start_test() {
                self.parse_test()?;
            }
            if self.eat_op(":") && self.can_start_test() {
                self.parse_test()?;
            }
            return Ok(());
        }
        self.parse_named_expression()?;
        if self.eat_op(":") {
            if self.can_start_test() {
                self.parse_test()?;
            }
            if self.eat_op(":") && self.can_start_test() {
                self.parse_test()?;
            }
        }
        Ok(())
    }

    fn parse_yield(&mut self) -> Result<(), ()> {
        self.expect_name("yield")?;
        if self.eat_name("from") {
            self.parse_test()?;
        } else if self.can_start_test() {
            self.parse_testlist()?;
        }
        Ok(())
    }

    fn parse_lambda(&mut self) -> Result<(), ()> {
        self.expect_name("lambda")?;
        let mut seen_param = false;
        let mut seen_default = false;
        let mut seen_star = false;
        let mut seen_double_star = false;
        let mut seen_slash = false;
        if !self.at_op(":") {
            loop {
                if seen_double_star {
                    return Err(());
                }
                if self.eat_op("/") {
                    if seen_slash || !seen_param || seen_star {
                        return Err(());
                    }
                    seen_slash = true;
                } else if self.eat_op("**") {
                    self.expect_identifier()?;
                    seen_double_star = true;
                } else if self.eat_op("*") {
                    if seen_star {
                        return Err(());
                    }
                    seen_star = true;
                    if matches!(self.peek(), Token::Name(name) if !is_keyword(name)) {
                        self.advance();
                    }
                } else {
                    self.expect_identifier()?;
                    if self.eat_op("=") {
                        self.parse_test()?;
                        seen_default = true;
                    } else if seen_default && !seen_star {
                        return Err(());
                    }
                }
                seen_param = true;
                if !self.eat_op(",") {
                    break;
                }
                if self.at_op(":") {
                    break;
                }
            }
        }
        self.expect_op(":")?;
        self.parse_test()
    }
}

#[cfg(test)]
mod tests {
    use super::is_valid_expression;

    #[test]
    fn rejects_pathological_recursion_instead_of_overflowing() {
        for text in [
            format!("{}x", "not ".repeat(100_000)),
            format!("{}x", "-".repeat(100_000)),
            format!("{}x", "lambda: ".repeat(100_000)),
        ] {
            assert!(!is_valid_expression(&text));
        }
    }

    #[test]
    fn accepts_common_filter_expressions() {
        for text in [
            "True",
            "x",
            "x and (y or z)",
            "not x",
            "x if y else z",
            "width > 100",
            "id in ('a', 'b')",
            "a < b <= c",
            "items[-1]",
            "metadata['title'].lower()",
            "len(x) == 2",
            "[x for x in y if x]",
            "{k: v for k, v in items}",
            "lambda x, y=1: x + y",
            "f(1, key=2, *args, **kwargs)",
            "x[1:2:3]",
            "1_000 + 0x1F",
            "'a' 'b'",
            "f'{x!r:>10}'",
            "await x",
            "(yield 1)",
            "0x_ff",
            "0b_1",
            "1if 1else 2",
            "f(**a, b=1)",
            "x[a:=1]",
        ] {
            assert!(is_valid_expression(text), "{text:?} should be valid");
        }
    }

    #[test]
    fn rejects_invalid_filter_expressions() {
        for text in [
            "",
            "(",
            "x and",
            "x = 1",
            "x; y",
            "1 2",
            "if x",
            "x if y",
            "*x",
            "(*x)",
            "f(1,,2)",
            "[1 2]",
            "x[]",
            "x.",
            "x := 1",
            "  x",
            "x\ny",
            "f'{}'",
            "f'{'",
            "f'}'",
            "ur'a'",
            "0x",
            "1__0",
            "def f(): pass",
            "yield",
        ] {
            assert!(!is_valid_expression(text), "{text:?} should be invalid");
        }
    }

    #[test]
    fn deeply_nested_filter_is_rejected_without_recursing_unboundedly() {
        let text = format!("{}1{}", "(".repeat(20_000), ")".repeat(20_000));
        assert!(!is_valid_expression(&text));
    }

    #[test]
    fn string_escapes_follow_python() {
        // \u escapes allow any 4 hex digits, including surrogates.
        assert!(is_valid_expression(r#""\u0041""#));
        assert!(is_valid_expression(r#""\uD800""#));
        assert!(!is_valid_expression(r#""\u12""#));
        // \U escapes must stay inside the Unicode range (surrogates are
        // allowed in source text just like CPython).
        assert!(is_valid_expression(r#""\U0000D800""#));
        assert!(is_valid_expression(r#""\U0010FFFF""#));
        assert!(!is_valid_expression(r#""\U00110000""#));
        assert!(!is_valid_expression(r#""\U0001F60""#));
        // \x takes exactly two hex digits.
        assert!(is_valid_expression(r#""\x41""#));
        assert!(!is_valid_expression(r#""\x4""#));
        // Named escapes have no Unicode name table here, so they are
        // conservatively rejected instead of accepting an unknown name.
        assert!(!is_valid_expression(r#""\N{LATIN SMALL LETTER A}""#));
        assert!(!is_valid_expression(r#""\N{NOT A REAL NAME}""#));
        // Raw strings and bytes literals keep the text as-is.
        assert!(is_valid_expression(r#"r"\N{""#));
        assert!(is_valid_expression(r#"b"\N{LATIN SMALL LETTER A}""#));
        assert!(is_valid_expression(r#"b"\u0041""#));
    }

    #[test]
    fn f_strings_validate_nested_fields() {
        assert!(is_valid_expression("f'{x:{width}}'"));
        assert!(is_valid_expression("f'{x=}'"));
        assert!(!is_valid_expression("f'{x!q}'"));
        assert!(!is_valid_expression("f'{}'"));
    }

    #[test]
    fn indentation_and_newlines_follow_python() {
        assert!(is_valid_expression("\nx"));
        assert!(is_valid_expression("# comment\nx"));
        assert!(is_valid_expression("x\n# trailing comment"));
        assert!(!is_valid_expression("x\ny"));
        assert!(!is_valid_expression("  x"));
        assert!(is_valid_expression("(x\n)"));
    }

    #[test]
    fn valid_long_filter_expressions_are_not_size_limited() {
        let expression = format!("{}x", "x and ".repeat(300));
        assert!(is_valid_expression(&expression));
        assert!(is_valid_expression(&format!("'{}'", "x".repeat(17_000))));
    }
}
