use std::collections::HashSet;
use std::fmt;
use std::ops::Range;

const MAX_DEPTH: usize = 100;

#[derive(Debug)]
pub(crate) struct SyntaxError {
    position: usize,
    detail: &'static str,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} at byte {}", self.detail, self.position)
    }
}

pub(crate) struct Node {
    pub span: Range<usize>,
    pub kind: Kind,
}

pub(crate) enum Kind {
    Object(Object),
    Array(Array),
    String(String),
    Number,
    Literal,
}

pub(crate) struct Object {
    pub properties: Vec<Property>,
    pub close: usize,
}

pub(crate) struct Property {
    pub key: String,
    pub value: Node,
    pub comma: Option<usize>,
}

pub(crate) struct Array {
    pub items: Vec<Item>,
    pub close: usize,
}

pub(crate) struct Item {
    pub value: Node,
    pub comma: Option<usize>,
}

impl Node {
    pub fn object(&self) -> Option<&Object> {
        match &self.kind {
            Kind::Object(object) => Some(object),
            _ => None,
        }
    }

    pub fn array(&self) -> Option<&Array> {
        match &self.kind {
            Kind::Array(array) => Some(array),
            _ => None,
        }
    }

    pub fn string(&self) -> Option<&str> {
        match &self.kind {
            Kind::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn raw<'a>(&self, source: &'a str) -> &'a str {
        &source[self.span.clone()]
    }
}

impl Object {
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.properties
            .iter()
            .find(|field| field.key == key)
            .map(|field| &field.value)
    }

    pub fn string(&self, key: &str) -> Option<&str> {
        self.get(key)?.string()
    }
}

pub(crate) fn parse(text: &str) -> Result<Node, SyntaxError> {
    let mut parser = Parser { text, position: 0 };
    parser.trivia()?;
    let root = parser.value(0)?;
    parser.trivia()?;
    if parser.position != text.len() {
        return Err(parser.error("Unexpected data after JSON"));
    }
    Ok(root)
}

struct Parser<'a> {
    text: &'a str,
    position: usize,
}

impl Parser<'_> {
    fn value(&mut self, depth: usize) -> Result<Node, SyntaxError> {
        if depth > MAX_DEPTH {
            return Err(self.error("The JSON is nested too deeply"));
        }
        let start = self.position;
        let kind = match self.peek() {
            Some(b'{') => Kind::Object(self.object(depth)?),
            Some(b'[') => Kind::Array(self.array(depth)?),
            Some(b'"') => Kind::String(self.string()?),
            Some(b'-' | b'0'..=b'9') => {
                self.number()?;
                Kind::Number
            }
            Some(b't') => self.literal("true")?,
            Some(b'f') => self.literal("false")?,
            Some(b'n') => self.literal("null")?,
            _ => return Err(self.error("Expected a JSON value")),
        };
        Ok(Node {
            span: start..self.position,
            kind,
        })
    }

    fn object(&mut self, depth: usize) -> Result<Object, SyntaxError> {
        self.position += 1;
        self.trivia()?;
        let mut properties = Vec::new();
        let mut names = HashSet::new();
        while self.peek() != Some(b'}') {
            let key = self.string()?;
            if !names.insert(key.clone()) {
                return Err(self.error("Duplicate JSON property"));
            }
            self.trivia()?;
            self.require(b':', "Expected a colon after the property name")?;
            self.trivia()?;
            let value = self.value(depth + 1)?;
            let comma = self.separator(b'}')?;
            properties.push(Property { key, value, comma });
        }
        let close = self.position;
        self.position += 1;
        Ok(Object { properties, close })
    }

    fn array(&mut self, depth: usize) -> Result<Array, SyntaxError> {
        self.position += 1;
        self.trivia()?;
        let mut items = Vec::new();
        while self.peek() != Some(b']') {
            let value = self.value(depth + 1)?;
            let comma = self.separator(b']')?;
            items.push(Item { value, comma });
        }
        let close = self.position;
        self.position += 1;
        Ok(Array { items, close })
    }

    fn separator(&mut self, close: u8) -> Result<Option<usize>, SyntaxError> {
        self.trivia()?;
        if self.peek() == Some(close) {
            return Ok(None);
        }
        let comma = self.position;
        self.require(b',', "Expected a JSON comma or closing delimiter")?;
        self.trivia()?;
        Ok(Some(comma))
    }

    fn string(&mut self) -> Result<String, SyntaxError> {
        let start = self.position;
        self.require(b'"', "Expected a JSON string")?;
        while let Some(next) = self.peek() {
            self.position += 1;
            if next == b'"' {
                return serde_json::from_str(&self.text[start..self.position])
                    .map_err(|_| self.error("Invalid JSON string"));
            }
            if next == b'\\' && self.peek().is_some() {
                self.position += 1;
            }
        }
        Err(self.error("Unterminated JSON string"))
    }

    fn number(&mut self) -> Result<(), SyntaxError> {
        self.eat(b'-');
        if !self.eat(b'0') {
            self.digits()?;
        }
        if self.eat(b'.') {
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            self.digits()?;
        }
        Ok(())
    }

    fn digits(&mut self) -> Result<(), SyntaxError> {
        let start = self.position;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.position += 1;
        }
        if self.position == start {
            return Err(self.error("Invalid JSON number"));
        }
        Ok(())
    }

    fn literal(&mut self, spelling: &str) -> Result<Kind, SyntaxError> {
        if self.text[self.position..].starts_with(spelling) {
            self.position += spelling.len();
            Ok(Kind::Literal)
        } else {
            Err(self.error("Invalid JSON literal"))
        }
    }

    fn trivia(&mut self) -> Result<(), SyntaxError> {
        loop {
            let rest = &self.text[self.position..];
            if let Some(after) = rest.strip_prefix("//") {
                self.position += 2 + after.find('\n').unwrap_or(after.len());
            } else if let Some(after) = rest.strip_prefix("/*") {
                self.position += after
                    .find("*/")
                    .ok_or_else(|| self.error("Unterminated JSON comment"))?
                    + 4;
            } else if let Some(ch) = rest
                .chars()
                .next()
                .filter(|ch| ch.is_whitespace() || *ch == '\u{feff}')
            {
                self.position += ch.len_utf8();
            } else {
                return Ok(());
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.position).copied()
    }

    fn eat(&mut self, token: u8) -> bool {
        if self.peek() == Some(token) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn require(&mut self, token: u8, detail: &'static str) -> Result<(), SyntaxError> {
        self.eat(token)
            .then_some(())
            .ok_or_else(|| self.error(detail))
    }

    fn error(&self, detail: &'static str) -> SyntaxError {
        SyntaxError {
            position: self.position,
            detail,
        }
    }
}

#[derive(Default)]
pub(crate) struct Edits(Vec<(Range<usize>, String)>);

impl Edits {
    pub fn replace(&mut self, span: Range<usize>, text: String) {
        self.0.push((span, text));
    }
    pub fn insert(&mut self, at: usize, text: String) {
        self.replace(at..at, text);
    }
    pub fn remove(&mut self, span: Range<usize>) {
        self.replace(span, String::new());
    }

    pub fn apply(mut self, source: &str) -> Result<String, SyntaxError> {
        self.0.sort_by_key(|(span, _)| (span.start, span.end));
        let mut output = String::with_capacity(source.len());
        let mut cursor = 0;
        for (span, text) in self.0 {
            if span.start < cursor {
                return Err(SyntaxError {
                    position: span.start,
                    detail: "Overlapping hook changes",
                });
            }
            output.push_str(&source[cursor..span.start]);
            output.push_str(&text);
            cursor = span.end;
        }
        output.push_str(&source[cursor..]);
        Ok(output)
    }
}
