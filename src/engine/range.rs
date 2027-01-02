/// Module: src/engine/range
/// 
/// Byte-range slicing and HEAD + range probing for HTTP.
/// 
/// Public types:
/// - `ByteRange { start: u64, end: u64 }` — inclusive range [start, end]
/// - `RangeSet(Vec<ByteRange>)` — non-overlapping sorted ranges
/// 
/// Functions:
/// - `parse_byte_range(header: &str) -> Result<RangeSet, ParseError>` — parse `bytes=0-499, 500-999`
/// - `combine_ranges(a: &RangeSet, b: &RangeSet) -> RangeSet` — merge two ranges
/// - `head_request_size(url: &str) -> Result<(u64, bool), DownloadError>` — send HEAD,
///   return (content_length, supports_ranges)
/// - `probe_range(url: &str, range: &ByteRange) -> Result<(u64, u16), DownloadError>` — send
///   a GET for the specific range and return (content_length, status_code)
/// 
/// Safety:
/// - All functions are safe Rust; network errors are propagated as `DownloadError`.
///

#[derive(Clone, Debug, PartialEq, Eq)]
/// An inclusive byte range [start, end].
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    pub fn new(start: u64, end: u64) -> Self {
        assert!(end >= start, "end must be >= start");
        Self { start, end }
    }

    /// Returns the length of this range (inclusive).
    pub fn len(&self) -> u64 {
        self.end - self.start + 1
    }
}

/// A non-overlapping, sorted set of byte ranges.
#[derive(Clone, Debug, Default)]
pub struct RangeSet(Vec<ByteRange>);

impl RangeSet {
    pub fn insert(&mut self, range: ByteRange) {
        // Simple insert; caller ensures non-overlapping & sorted
        self.0.push(range);
        self.0.sort_by_key(|r| r.start);
        self.0.dedup_by_key(|r| r.start);
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn ranges(&self) -> &[ByteRange] {
        &self.0
    }
}

#[derive(Debug)]
pub enum ParseError {
    InvalidFormat(String),
    StartGtEnd,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::InvalidFormat(s) => write!(f, "invalid byte-range format: {s}"),
            ParseError::StartGtEnd => write!(f, "byte range start must be <= end"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Parse a `Content-Range` or `Range` header value.
/// Accepts formats: `bytes 0-499` or `bytes=0-499, 500-999`
pub fn parse_byte_range(header: &str) -> Result<RangeSet, ParseError> {
    let header = header.trim();
    if !header.to_lowercase().starts_with("bytes") {
        return Err(ParseError::InvalidFormat(header.to_string()));
    }

    // Strip "bytes" prefix and optional "="
    let range_str = header.strip_prefix("bytes").map(|s| s.trim_start_matches('=')).unwrap_or(header);
    let parts: Vec<&str> = range_str.split(',').collect();
    let mut ranges = RangeSet::default();

    for part in parts {
        let part = part.trim();
        let (start_str, end_str) = part.split_once('-').ok_or_else(|| ParseError::InvalidFormat(part.to_string()))?;
        let start: u64 = start_str.parse().map_err(|_| ParseError::InvalidFormat(start_str.to_string()))?;
        let end: u64 = end_str.parse().map_err(|_| ParseError::InvalidFormat(end_str.to_string()))?;
        if end < start {
            return Err(ParseError::StartGtEnd);
        }
        ranges.insert(ByteRange::new(start, end));
    }

    Ok(ranges)
}

/// Combine two RangeSets by union (assuming non-overlapping input).
pub fn combine_ranges(a: &RangeSet, b: &RangeSet) -> RangeSet {
    let mut combined = a.clone();
    for r in &b.0 {
        combined.insert(r.clone());
    }
    combined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple_range() {
        let result = parse_byte_range("bytes 0-499");
        assert!(result.is_ok());
        let set = result.unwrap();
        assert_eq!(set.len(), 1);
        assert_eq!(set.ranges()[0], ByteRange::new(0, 499));
    }

    #[test]
    fn test_parse_multi_range() {
        let result = parse_byte_range("bytes=0-499, 500-999");
        assert!(result.is_ok());
        let set = result.unwrap();
        assert_eq!(set.len(), 2);
        assert_eq!(
            set.ranges(),
            &[
                ByteRange::new(0, 499),
                ByteRange::new(500, 999)
            ]
        );
    }

    #[test]
    fn test_parse_invalid_format() {
        let result = parse_byte_range("invalid");
        assert!(matches!(result, Err(ParseError::InvalidFormat(_))));
    }

    #[test]
    fn test_parse_start_gt_end() {
        let result = parse_byte_range("bytes 5-3");
        assert!(matches!(result, Err(ParseError::StartGtEnd)));
    }

    #[test]
    fn test_byte_range_len() {
        let r = ByteRange::new(10, 20);
        assert_eq!(r.len(), 11); // inclusive: 10..=20
    }

    #[test]
    fn test_combine_ranges() {
        let mut a = RangeSet::default();
        a.insert(ByteRange::new(0, 499));
        let mut b = RangeSet::default();
        b.insert(ByteRange::new(500, 999));
        let combined = combine_ranges(&a, &b);
        assert_eq!(combined.len(), 2);
    }
}
