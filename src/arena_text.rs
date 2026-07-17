use std::fmt;

/// A single card entry in a deck list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeckEntry {
    pub count: u32,
    pub name: String,
    pub set: Option<String>,
    pub collector_number: Option<String>,
}

impl DeckEntry {
    pub fn new(count: u32, name: impl Into<String>) -> Self {
        Self {
            count,
            name: name.into(),
            set: None,
            collector_number: None,
        }
    }

    pub fn with_set(count: u32, name: impl Into<String>, set: impl Into<String>) -> Self {
        Self {
            count,
            name: name.into(),
            set: Some(set.into()),
            collector_number: None,
        }
    }

    pub fn full(count: u32, name: impl Into<String>, set: impl Into<String>, collector_number: impl Into<String>) -> Self {
        Self {
            count,
            name: name.into(),
            set: Some(set.into()),
            collector_number: Some(collector_number.into()),
        }
    }
}

/// A deck in MTGA text format, with main deck and optional sideboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArenaDeck {
    pub name: Option<String>,
    pub main: Vec<DeckEntry>,
    pub sideboard: Vec<DeckEntry>,
}

impl ArenaDeck {
    pub fn new() -> Self {
        Self {
            name: None,
            main: Vec::new(),
            sideboard: Vec::new(),
        }
    }

    pub fn main_count(&self) -> u32 {
        self.main.iter().map(|e| e.count).sum()
    }

    pub fn sideboard_count(&self) -> u32 {
        self.sideboard.iter().map(|e| e.count).sum()
    }
}

impl Default for ArenaDeck {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse an MTGA text format deck list.
///
/// Supported formats:
/// - `<count> <card_name>`
/// - `<count>x <card_name>` (optional x suffix)
/// - `<count> <card_name> (<set_code>) <collector_number>`
/// - `<count> <card_name> (<set_code>)`
/// - Sideboard section starts with a line containing only "Sideboard"
/// - Blank lines are ignored
pub fn parse(input: &str) -> Result<ArenaDeck, ParseError> {
    let mut deck = ArenaDeck::new();
    let mut in_sideboard = false;

    for (line_no, raw_line) in input.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        // Sideboard section marker
        if line.eq_ignore_ascii_case("Sideboard") {
            in_sideboard = true;
            continue;
        }

        let entry = parse_line(line).map_err(|e| ParseError {
            line: line_no + 1,
            source: e,
        })?;

        if in_sideboard {
            deck.sideboard.push(entry);
        } else {
            deck.main.push(entry);
        }
    }

    Ok(deck)
}

#[derive(Debug, Clone)]
pub struct ParseError {
    pub line: usize,
    pub source: LineError,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.source)
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone)]
pub enum LineError {
    MissingCount,
    InvalidCount(String),
    MissingName,
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LineError::MissingCount => write!(f, "missing card count"),
            LineError::InvalidCount(s) => write!(f, "invalid count: {s:?}"),
            LineError::MissingName => write!(f, "missing card name"),
        }
    }
}

impl std::error::Error for LineError {}

fn parse_line(line: &str) -> Result<DeckEntry, LineError> {
    let mut chars = line.chars().peekable();

    // Parse count (digits)
    let count_str: String = chars.by_ref().take_while(|c| c.is_ascii_digit()).collect();
    if count_str.is_empty() {
        return Err(LineError::MissingCount);
    }
    let count: u32 = count_str.parse().map_err(|_| LineError::InvalidCount(count_str))?;

    // Skip optional 'x' after count
    if chars.peek() == Some(&'x') || chars.peek() == Some(&'X') {
        chars.next();
    }

    // Skip whitespace
    while chars.peek() == Some(&' ') || chars.peek() == Some(&'\t') {
        chars.next();
    }

    let rest: String = chars.collect();
    let rest = rest.trim();
    if rest.is_empty() {
        return Err(LineError::MissingName);
    }

    // Try to extract (SET) collector_number from the end
    let (name, set, collector_number) = extract_set_info(rest);

    Ok(DeckEntry {
        count,
        name: name.to_string(),
        set,
        collector_number,
    })
}

/// Extract optional "(SET) number" suffix from a card name string.
fn extract_set_info(s: &str) -> (String, Option<String>, Option<String>) {
    // Look for last closing paren
    if let Some(close) = s.rfind(')') {
        // Find matching open paren
        if let Some(open) = s[..close].rfind('(') {
            let set_code = s[open + 1..close].trim();
            // Validate: set code should be 2-5 alphanumeric chars
            if set_code.len() >= 2
                && set_code.len() <= 8
                && set_code.chars().all(|c| c.is_ascii_alphanumeric())
            {
                let name = s[..open].trim().to_string();
                let after = s[close + 1..].trim().to_string();
                if after.is_empty() {
                    return (name, Some(set_code.to_uppercase()), None);
                } else {
                    return (
                        name,
                        Some(set_code.to_uppercase()),
                        Some(after),
                    );
                }
            }
        }
    }
    (s.to_string(), None, None)
}

/// Serialize an ArenaDeck to MTGA text format.
pub fn to_text(deck: &ArenaDeck) -> String {
    let mut out = String::new();

    for entry in &deck.main {
        out.push_str(&format_entry(entry));
        out.push('\n');
    }

    if !deck.sideboard.is_empty() {
        out.push_str("\nSideboard\n");
        for entry in &deck.sideboard {
            out.push_str(&format_entry(entry));
            out.push('\n');
        }
    }

    out
}

fn format_entry(entry: &DeckEntry) -> String {
    match (&entry.set, &entry.collector_number) {
        (Some(set), Some(cn)) => format!("{} {} ({}) {}", entry.count, entry.name, set, cn),
        (Some(set), None) => format!("{} {} ({})", entry.count, entry.name, set),
        (None, _) => format!("{} {}", entry.count, entry.name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_simple() {
        let input = "4 Lightning Bolt\n2 Counterspell\n";
        let deck = parse(input).unwrap();
        assert_eq!(deck.main.len(), 2);
        assert_eq!(deck.main[0].count, 4);
        assert_eq!(deck.main[0].name, "Lightning Bolt");
        assert_eq!(deck.main[1].count, 2);
        assert_eq!(deck.sideboard.len(), 0);
    }

    #[test]
    fn parse_with_x_suffix() {
        let input = "4x Lightning Bolt\n";
        let deck = parse(input).unwrap();
        assert_eq!(deck.main[0].count, 4);
        assert_eq!(deck.main[0].name, "Lightning Bolt");
    }

    #[test]
    fn parse_with_set() {
        let input = "4 Lightning Bolt (M21) 146\n";
        let deck = parse(input).unwrap();
        assert_eq!(deck.main[0].count, 4);
        assert_eq!(deck.main[0].name, "Lightning Bolt");
        assert_eq!(deck.main[0].set.as_deref(), Some("M21"));
        assert_eq!(deck.main[0].collector_number.as_deref(), Some("146"));
    }

    #[test]
    fn parse_set_only() {
        let input = "4 Lightning Bolt (M21)\n";
        let deck = parse(input).unwrap();
        assert_eq!(deck.main[0].set.as_deref(), Some("M21"));
        assert!(deck.main[0].collector_number.is_none());
    }

    #[test]
    fn parse_sideboard() {
        let input = "4 Lightning Bolt\n\nSideboard\n1 Negate\n2 Duress\n";
        let deck = parse(input).unwrap();
        assert_eq!(deck.main.len(), 1);
        assert_eq!(deck.sideboard.len(), 2);
        assert_eq!(deck.sideboard[0].name, "Negate");
    }

    #[test]
    fn roundtrip() {
        let input = "4 Lightning Bolt (M21) 146\n2 Counterspell\n\nSideboard\n1 Negate\n";
        let deck = parse(input).unwrap();
        let output = to_text(&deck);
        assert_eq!(output.trim(), input.trim());
    }

    #[test]
    fn parse_empty() {
        let deck = parse("").unwrap();
        assert!(deck.main.is_empty());
        assert!(deck.sideboard.is_empty());
    }
}
