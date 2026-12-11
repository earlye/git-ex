//! Text layout helpers shared by the interactive commands.

use unicode_width::UnicodeWidthChar;

/// One visual line, at most `max_width` display columns wide. A string that is
/// too wide is cut to a prefix that ends with U+2026 (`…`).
pub(crate) fn truncate_to_width(s: &str, max_width: u16) -> String {
    let max = max_width as usize;
    if max == 0 {
        return String::new();
    }
    let char_width = |ch: char| UnicodeWidthChar::width(ch).unwrap_or(0);
    let total: usize = s.chars().map(char_width).sum();
    if total <= max {
        return s.to_string();
    }
    // One column is reserved for the ellipsis.
    let prefix_max = max - 1;
    let mut width = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let cw = char_width(ch);
        if width + cw > prefix_max {
            break;
        }
        width += cw;
        out.push(ch);
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn a_string_that_fits_is_returned_unchanged() {
        assert_eq!(truncate_to_width("abc", 3), "abc");
        assert_eq!(truncate_to_width("", 3), "");
    }

    #[test]
    fn a_string_that_is_too_wide_ends_with_an_ellipsis() {
        assert_eq!(truncate_to_width("abcdef", 3), "ab…");
        assert_eq!(truncate_to_width("abcdef", 1), "…");
    }

    #[test]
    fn zero_width_gives_an_empty_string() {
        assert_eq!(truncate_to_width("abc", 0), "");
    }

    #[test]
    fn double_width_characters_stay_within_the_maximum() {
        let s = "日本語のテキスト";
        for max in 0..=20u16 {
            let out = truncate_to_width(s, max);
            assert!(
                out.width() <= max as usize,
                "width {} > {max} for {out:?}",
                out.width()
            );
        }
        // A double-width character plus the ellipsis needs three columns, so at width 2 only
        // the ellipsis fits.
        assert_eq!(truncate_to_width(s, 2), "…");
        assert_eq!(truncate_to_width(s, 5), "日本…");
        assert_eq!(truncate_to_width(s, 16), s);
    }
}
