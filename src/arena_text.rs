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
/// - Section headers on their own line: "Commander", "Companion", "Deck" (main), "Sideboard"
/// - Blank lines are ignored
pub fn parse(input: &str) -> Result<ArenaDeck, ParseError> {
    let mut deck = ArenaDeck::new();
    let mut in_sideboard = false;

    for (line_no, raw_line) in input.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        // Section markers
        if line.eq_ignore_ascii_case("Sideboard") {
            in_sideboard = true;
            continue;
        }
        if line.eq_ignore_ascii_case("Commander")
            || line.eq_ignore_ascii_case("Companion")
            || line.eq_ignore_ascii_case("Deck")
        {
            in_sideboard = false;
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

/// Split one CSV row into fields, honoring double-quoted fields.
///
/// A field is quoted if it starts with `"`; a `""` inside a quoted field is an
/// escaped quote. Unquoted fields are trimmed of surrounding whitespace.
fn split_csv_row(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' {
            fields.push(std::mem::take(&mut field));
        } else {
            field.push(c);
        }
    }
    fields.push(field);
    fields
}

/// Parse a collection CSV (e.g. from the mtga-collection-extractor) into deck entries.
///
/// The header row is matched by column name (case-insensitive). Recognized
/// columns: `count`, `name`, `set`, `cn`; any other columns (e.g. `card_id`)
/// are ignored. Rows without a `name` are skipped, so unknown-card exports that
/// only carry an ArenaID contribute nothing.
pub fn parse_collection_csv(input: &str) -> Result<Vec<DeckEntry>, String> {
    let input = input.trim_start_matches('\u{feff}');
    let mut rows = input.lines().filter(|l| !l.trim().is_empty());

    let header = rows
        .next()
        .ok_or_else(|| "empty CSV".to_string())?;
    let header_fields = split_csv_row(header);
    let column = |name: &str| {
        header_fields
            .iter()
            .position(|h| h.trim().eq_ignore_ascii_case(name))
    };

    let i_count = column("count").ok_or_else(|| "missing 'count' column".to_string())?;
    let i_name = column("name").ok_or_else(|| "missing 'name' column".to_string())?;
    let i_set = column("set");
    let i_cn = column("cn");

    let mut entries = Vec::new();
    for row in rows {
        let fields = split_csv_row(row);
        let name = fields
            .get(i_name)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let count = fields
            .get(i_count)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        let set = i_set
            .and_then(|i| fields.get(i))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let cn = i_cn
            .and_then(|i| fields.get(i))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        entries.push(DeckEntry {
            count,
            name,
            set,
            collector_number: cn,
        });
    }

    if entries.is_empty() {
        return Err("no rows with a non-empty 'name' column".to_string());
    }
    Ok(entries)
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

    #[test]
    fn parse_commander_deck_sections() {
        let input = "Commander\n1 Crucias, Titan of the Waves (Y23) 18\n\nDeck\n1 Blood Crypt (RNA) 245\n87 Mountain (KTK) 256\n\nSideboard\n1 Negate\n";
        let deck = parse(input).unwrap();
        assert_eq!(deck.main.len(), 3);
        assert_eq!(deck.main[0].name, "Crucias, Titan of the Waves");
        assert_eq!(deck.main[1].name, "Blood Crypt");
        assert_eq!(deck.sideboard.len(), 1);
        assert_eq!(deck.sideboard[0].name, "Negate");
    }

    #[test]
    fn parse_collection_csv_basic() {
        let input = "card_id,count,name,set,cn\n77106,4,+2 Mace,AFR,1\n81204,2,\"A-Alrund, God of the Cosmos\",KHM,40\n";
        let entries = parse_collection_csv(input).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].count, 4);
        assert_eq!(entries[0].name, "+2 Mace");
        assert_eq!(entries[0].set.as_deref(), Some("AFR"));
        assert_eq!(entries[0].collector_number.as_deref(), Some("1"));
        assert_eq!(entries[1].name, "A-Alrund, God of the Cosmos");
        assert_eq!(entries[1].set.as_deref(), Some("KHM"));
        assert_eq!(entries[1].collector_number.as_deref(), Some("40"));
    }

    #[test]
    fn parse_collection_csv_skips_unnamed_rows() {
        let input = "Count,Name,ArenaID\n1,,2165\n2,Lightning Bolt,0\n";
        let entries = parse_collection_csv(input).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Lightning Bolt");
        assert_eq!(entries[0].count, 2);
    }

    #[test]
    fn parse_collection_csv_missing_name_column() {
        let err = parse_collection_csv("card_id,count,set,cn\n77106,4,AFR,1\n").unwrap_err();
        assert!(err.contains("name"));
    }
}
