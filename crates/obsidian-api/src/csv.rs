// SPDX-License-Identifier: Apache-2.0

//! CSV writing that is safe to open in a spreadsheet.

/// Formats one CSV field.
///
/// Every field is quoted. Fields that a spreadsheet would treat as a formula
/// (starting with `=`, `+`, `-`, `@`, tab or carriage return) get a leading
/// `'`, so a process named `=HYPERLINK(…)` stays plain text ("CSV injection").
pub fn field(value: &str) -> String {
    let neutral = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_owned()
    };
    format!("\"{}\"", neutral.replace('"', "\"\""))
}

/// Formats a row, ending in CRLF as RFC 4180 says.
pub fn row<'a>(fields: impl IntoIterator<Item = &'a str>) -> String {
    let mut line = fields.into_iter().map(field).collect::<Vec<_>>().join(",");
    line.push_str("\r\n");
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_and_escapes() {
        assert_eq!(field("ls"), r#""ls""#);
        assert_eq!(field(r#"say "hi""#), r#""say ""hi""""#);
        assert_eq!(field("a,b\nc"), "\"a,b\nc\"");
    }

    #[test]
    fn neutralises_formulas() {
        for evil in ["=1+1", "+cmd", "-2+3", "@SUM(A1)", "\t=x", "\r=x"] {
            assert!(field(evil).starts_with("\"'"), "{evil:?}");
        }
        assert_eq!(field("cmd -la"), "\"cmd -la\"");
    }

    #[test]
    fn rows_end_in_crlf() {
        assert_eq!(row(["a", "b"]), "\"a\",\"b\"\r\n");
    }
}
