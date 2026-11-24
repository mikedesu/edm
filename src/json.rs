//! Just enough of JSON to read what `yt-dlp` prints: a line that holds one value, which is
//! mostly a map of names to texts and numbers.
//!
//! What is read here comes from another program, which had it from the net. So nothing in
//! it is trusted to be well made: a value that is not JSON is no value, and one that is
//! nested deeper than anything `yt-dlp` prints is none either.

/// How deep lists and maps may lie inside one another.
const DEPTH: usize = 32;

/// A value, as JSON has them.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<Value>),
    /// Names and what they stand for, in the order they were written in.
    Map(Vec<(String, Value)>),
}

impl Value {
    /// What `name` stands for in a map. `None` in anything else, and for a name the map
    /// does not have.
    pub fn get(&self, name: &str) -> Option<&Value> {
        match self {
            Self::Map(entries) => entries
                .iter()
                .find_map(|(key, value)| (key == name).then_some(value)),
            _ => None,
        }
    }

    /// The text that `name` stands for in a map, if it stands for a text.
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The number that `name` stands for in a map, if it stands for one that can be counted
    /// with.
    pub fn number(&self, name: &str) -> Option<f64> {
        match self.get(name)? {
            Self::Number(number) if number.is_finite() => Some(*number),
            _ => None,
        }
    }

    /// Whether `name` stands for `true` in a map.
    pub fn is_true(&self, name: &str) -> bool {
        self.get(name) == Some(&Self::Bool(true))
    }

    /// The names of the map that `name` stands for and the texts they stand for, in order.
    /// What stands for anything but a text is left out.
    pub fn texts(&self, name: &str) -> Vec<(&str, &str)> {
        let Some(Self::Map(entries)) = self.get(name) else {
            return Vec::new();
        };
        entries
            .iter()
            .filter_map(|(key, value)| match value {
                Self::Text(text) => Some((key.as_str(), text.as_str())),
                _ => None,
            })
            .collect()
    }
}

/// Read `text` as one value, with nothing but white space around it. `None` if it is not
/// one.
pub fn parse(text: &str) -> Option<Value> {
    let mut reader = Reader {
        rest: text.as_bytes(),
    };
    let value = reader.value(0)?;
    reader.space();
    reader.rest.is_empty().then_some(value)
}

/// What is left to read.
struct Reader<'a> {
    rest: &'a [u8],
}

impl Reader<'_> {
    fn space(&mut self) {
        let blank = |byte: &u8| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r');
        let space = self.rest.iter().position(blank);
        self.rest = &self.rest[space.unwrap_or(self.rest.len())..];
    }

    /// Take `word` off the front, if that is what is there.
    fn take(&mut self, word: &[u8]) -> bool {
        match self.rest.strip_prefix(word) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        self.space();
        match self.rest.first()? {
            b'{' => self.map(depth),
            b'[' => self.list(depth),
            b'"' => self.text().map(Value::Text),
            b'n' if self.take(b"null") => Some(Value::Null),
            b't' if self.take(b"true") => Some(Value::Bool(true)),
            b'f' if self.take(b"false") => Some(Value::Bool(false)),
            // Python writes these three where a number is none, though JSON has no word
            // for them.
            b'N' if self.take(b"NaN") => Some(Value::Number(f64::NAN)),
            b'I' if self.take(b"Infinity") => Some(Value::Number(f64::INFINITY)),
            b'-' if self.take(b"-Infinity") => Some(Value::Number(f64::NEG_INFINITY)),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn number(&mut self) -> Option<Value> {
        let part = |byte: &u8| matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9');
        let length = self.rest.iter().take_while(|byte| part(byte)).count();
        let (digits, rest) = self.rest.split_at(length);
        self.rest = rest;
        let number = std::str::from_utf8(digits).ok()?.parse().ok()?;
        Some(Value::Number(number))
    }

    fn list(&mut self, depth: usize) -> Option<Value> {
        if depth >= DEPTH || !self.take(b"[") {
            return None;
        }
        let mut values = Vec::new();
        self.space();
        if self.take(b"]") {
            return Some(Value::List(values));
        }
        loop {
            values.push(self.value(depth + 1)?);
            self.space();
            if self.take(b"]") {
                return Some(Value::List(values));
            }
            if !self.take(b",") {
                return None;
            }
        }
    }

    fn map(&mut self, depth: usize) -> Option<Value> {
        if depth >= DEPTH || !self.take(b"{") {
            return None;
        }
        let mut entries = Vec::new();
        self.space();
        if self.take(b"}") {
            return Some(Value::Map(entries));
        }
        loop {
            self.space();
            let name = self.text()?;
            self.space();
            if !self.take(b":") {
                return None;
            }
            entries.push((name, self.value(depth + 1)?));
            self.space();
            if self.take(b"}") {
                return Some(Value::Map(entries));
            }
            if !self.take(b",") {
                return None;
            }
        }
    }

    /// A text between quotes, with what is spelt out after a `\` put back.
    fn text(&mut self) -> Option<String> {
        if !self.take(b"\"") {
            return None;
        }
        let mut text = Vec::new();
        loop {
            let (&byte, rest) = self.rest.split_first()?;
            self.rest = rest;
            match byte {
                b'"' => return String::from_utf8(text).ok(),
                b'\\' => {
                    let (&spelt, rest) = self.rest.split_first()?;
                    self.rest = rest;
                    let letter = match spelt {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.spelt_letter()?,
                        _ => return None,
                    };
                    text.extend(letter.encode_utf8(&mut [0; 4]).as_bytes());
                }
                byte => text.push(byte),
            }
        }
    }

    /// The letter that four digits in base sixteen stand for, after `\u`. A letter outside
    /// the first sixty-five thousand is spelt as two of these, one after the other. Half
    /// of such a pair alone is no letter, and is read as the mark that stands for one.
    fn spelt_letter(&mut self) -> Option<char> {
        const NO_LETTER: char = '\u{fffd}';
        let first = self.four_digits()?;
        if !(0xD800..0xE000).contains(&first) {
            return Some(char::from_u32(first).unwrap_or(NO_LETTER));
        }
        let before = self.rest;
        if first < 0xDC00
            && self.take(b"\\u")
            && let Some(second) = self.four_digits()
            && (0xDC00..0xE000).contains(&second)
        {
            let letter = 0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
            return Some(char::from_u32(letter).unwrap_or(NO_LETTER));
        }
        // What follows is no second half. It is read for what it is the next time round.
        self.rest = before;
        Some(NO_LETTER)
    }

    fn four_digits(&mut self) -> Option<u32> {
        let (digits, rest) = self.rest.split_at_checked(4)?;
        let digits = std::str::from_utf8(digits).ok()?;
        // A sign is no digit, though a number may be read with one.
        if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return None;
        }
        self.rest = rest;
        u32::from_str_radix(digits, 16).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Value {
        Value::Text(text.into())
    }

    #[test]
    fn a_line_of_yt_dlp_is_read() {
        // What yt-dlp prints of a film, with most of it left out.
        let line = r#"{"id": "jNQXAC9IVRw", "fulltitle": "Me at the zoo", "duration": 19,
            "is_live": false, "live_status": "not_live", "artist": null,
            "url": "https://rr2---sn.googlevideo.com/videoplayback?expire=1795572442&ip=1.2.3.4",
            "http_headers": {"User-Agent": "Mozilla/5.0 (X11)", "Accept": "*/*", "Odd": 3}}"#;
        let value = parse(line).expect("a value");
        assert_eq!(value.text("id"), Some("jNQXAC9IVRw"));
        assert_eq!(value.text("fulltitle"), Some("Me at the zoo"));
        assert_eq!(value.number("duration"), Some(19.0));
        assert!(!value.is_true("is_live"));
        assert_eq!(value.get("artist"), Some(&Value::Null));
        assert_eq!(value.text("artist"), None);
        assert_eq!(value.get("album"), None);
        // A number is no text, and a text no number.
        assert_eq!(value.text("duration"), None);
        assert_eq!(value.number("id"), None);
        assert_eq!(
            value.texts("http_headers"),
            [("User-Agent", "Mozilla/5.0 (X11)"), ("Accept", "*/*")]
        );
        assert_eq!(value.texts("id"), []);
        assert_eq!(value.texts("nothing"), []);
        assert!(
            value
                .text("url")
                .is_some_and(|url| url.ends_with("&ip=1.2.3.4"))
        );
    }

    #[test]
    fn every_kind_of_value_is_read() {
        assert_eq!(parse("null"), Some(Value::Null));
        assert_eq!(parse(" true "), Some(Value::Bool(true)));
        assert_eq!(parse("false\n"), Some(Value::Bool(false)));
        assert_eq!(parse("19"), Some(Value::Number(19.0)));
        assert_eq!(parse("-0.5e2"), Some(Value::Number(-50.0)));
        assert_eq!(parse("106.064"), Some(Value::Number(106.064)));
        assert_eq!(parse(r#""""#), Some(text("")));
        assert_eq!(parse("[]"), Some(Value::List(Vec::new())));
        assert_eq!(parse("{}"), Some(Value::Map(Vec::new())));
        assert_eq!(
            parse(r#"[1, "two", [null], {"three": 3}]"#),
            Some(Value::List(vec![
                Value::Number(1.0),
                text("two"),
                Value::List(vec![Value::Null]),
                Value::Map(vec![("three".into(), Value::Number(3.0))]),
            ]))
        );
        // A name that is there twice stands for what it stood for first.
        let twice = parse(r#"{"a": 1, "a": 2}"#).unwrap();
        assert_eq!(twice.number("a"), Some(1.0));
    }

    #[test]
    fn what_python_writes_for_no_number_is_read_and_not_counted_with() {
        for none in ["NaN", "Infinity", "-Infinity"] {
            let value = parse(&format!(r#"{{"duration": {none}}}"#)).expect(none);
            assert!(matches!(value.get("duration"), Some(Value::Number(_))));
            assert_eq!(value.number("duration"), None, "{none}");
        }
    }

    #[test]
    fn what_a_text_spells_out_is_put_back() {
        assert_eq!(
            parse(r#""a \"quoted\" \\ \/ line\nbreak\ttab\r\b\f""#),
            Some(text("a \"quoted\" \\ / line\nbreak\ttab\r\u{8}\u{c}"))
        );
        // Letters as yt-dlp writes them: everything outside ASCII is spelt out.
        assert_eq!(
            parse(r#""\uff33\uff30\uff21\uff23\uff25\u3000caf\u00e9""#),
            Some(text("ＳＰＡＣＥ\u{3000}café"))
        );
        // A letter outside the first sixty-five thousand is spelt as a pair.
        assert_eq!(
            parse(r#""lofi \ud83d\udcda beats""#),
            Some(text("lofi 📚 beats"))
        );
        assert_eq!(parse(r#""\uD83C\uDFB7""#), Some(text("🎷")));
        // Letters that are written as they are stay as they are.
        assert_eq!(parse("\"café 📚\""), Some(text("café 📚")));
    }

    #[test]
    fn half_a_pair_is_no_letter_and_spoils_nothing_else() {
        let mark = "\u{fffd}";
        assert_eq!(parse(r#""a\ud83db""#), Some(text(&format!("a{mark}b"))));
        assert_eq!(parse(r#""a\udcdab""#), Some(text(&format!("a{mark}b"))));
        assert_eq!(parse(r#""\ud83d""#), Some(text(mark)));
        // The first half, and then a letter that is whole.
        assert_eq!(parse(r#""\ud83d\u00e9""#), Some(text(&format!("{mark}é"))));
        // Two first halves, and the second of them with its other half.
        assert_eq!(
            parse(r#""\ud83d\ud83d\udcda""#),
            Some(text(&format!("{mark}📚")))
        );
    }

    #[test]
    fn what_is_not_json_is_no_value() {
        for not in [
            "",
            " ",
            "NA",
            "nul",
            "True",
            "{",
            "}",
            "[1,]",
            "[1 2]",
            "{\"a\"}",
            "{\"a\": }",
            "{\"a\": 1,}",
            "{a: 1}",
            "{'a': 1}",
            "\"no end",
            "\"bad \\x escape\"",
            "\"\\u12\"",
            "\"\\u+123\"",
            "\"\\uzzzz\"",
            "1 2",
            "{} {}",
            "--1",
            "1e",
            "- 1",
            "ERROR: [youtube] aaaaaaaaaaa: This video is unavailable",
        ] {
            assert_eq!(parse(not), None, "{not}");
        }
        // Bytes that are no letters, inside a text.
        let mut bytes = b"\"caf".to_vec();
        bytes.extend([0xE9, b'"']);
        assert_eq!(
            parse(&String::from_utf8_lossy(&bytes)),
            Some(text("caf\u{fffd}"))
        );
    }

    #[test]
    fn a_value_nested_too_deep_is_none() {
        let deep = |depth: usize| format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
        assert!(parse(&deep(DEPTH)).is_some());
        assert_eq!(parse(&deep(DEPTH + 1)), None);
        // Deep enough to run a reader that calls itself for each out of its room.
        assert_eq!(parse(&"[".repeat(200_000)), None);
        let maps = "{\"a\":".repeat(DEPTH + 1) + "1" + &"}".repeat(DEPTH + 1);
        assert_eq!(parse(&maps), None);
    }
}
