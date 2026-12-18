//! Match protected device names against wildcard patterns.

use crate::{Error, ErrorKind, Result};

/// A list of wildcard patterns that protect devices from accidental actions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtectList {
    patterns: Vec<String>,
}

impl ProtectList {
    /// Create a protect list from wildcard patterns.
    ///
    /// An empty pattern (after whitespace trim) returns a `Config` error.
    pub fn new(patterns: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut list = Vec::new();
        for pattern in patterns {
            if pattern.trim().is_empty() {
                return Err(Error::new(
                    ErrorKind::Config,
                    "a protect pattern must not be empty",
                ));
            }
            list.push(pattern);
        }
        Ok(Self { patterns: list })
    }

    /// Return the first pattern that matches the full `device_name`.
    pub fn matching(&self, device_name: &str) -> Option<&str> {
        self.patterns
            .iter()
            .find(|pattern| wildcard_matches(pattern, device_name))
            .map(String::as_str)
    }

    /// Return all patterns in this list.
    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }

    /// Return `true` when this list has no pattern.
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }
}

fn wildcard_matches(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    let mut pat_idx = 0usize;
    let mut txt_idx = 0usize;
    let mut star_pat: Option<usize> = None;
    let mut star_txt = 0usize;

    while txt_idx < txt.len() {
        if pat_idx < pat.len() && pat[pat_idx] == '*' {
            star_pat = Some(pat_idx);
            pat_idx += 1;
            star_txt = txt_idx;
        } else if pat_idx < pat.len()
            && (pat[pat_idx] == '?' || pat[pat_idx].eq_ignore_ascii_case(&txt[txt_idx]))
        {
            pat_idx += 1;
            txt_idx += 1;
        } else if let Some(saved_pat) = star_pat {
            pat_idx = saved_pat + 1;
            star_txt += 1;
            txt_idx = star_txt;
        } else {
            return false;
        }
    }

    while pat_idx < pat.len() && pat[pat_idx] == '*' {
        pat_idx += 1;
    }

    pat_idx == pat.len()
}

#[cfg(test)]
mod tests {
    use super::ProtectList;
    use crate::ErrorKind;

    #[test]
    fn wildcard_patterns_match_expected_names() {
        let ci = ProtectList::new([String::from("ci-*")]).expect("ci list");
        assert_eq!(ci.matching("ci-1"), Some("ci-*"));
        assert_eq!(ci.matching("CI-runner"), Some("ci-*"));
        assert_eq!(ci.matching("dev-1"), None);

        let dev = ProtectList::new([String::from("dev-?")]).expect("dev list");
        assert_eq!(dev.matching("dev-1"), Some("dev-?"));
        assert_eq!(dev.matching("dev-12"), None);

        let prod = ProtectList::new([String::from("prod")]).expect("prod list");
        assert_eq!(prod.matching("prod"), Some("prod"));
        assert_eq!(prod.matching("prod-1"), None);

        let all = ProtectList::new([String::from("*")]).expect("all list");
        assert_eq!(all.matching(""), Some("*"));
        assert_eq!(all.matching("any-device"), Some("*"));
    }

    #[test]
    fn empty_pattern_is_refused() {
        for bad in ["", "   ", "\t\n"] {
            let err = ProtectList::new([String::from(bad)]).expect_err("empty pattern");
            assert_eq!(err.kind(), ErrorKind::Config);
        }
    }

    #[test]
    fn matching_returns_first_pattern() {
        let list = ProtectList::new([
            String::from("shared-*"),
            String::from("ci-*"),
            String::from("*"),
        ])
        .expect("list");
        assert!(!list.is_empty());
        assert_eq!(list.patterns().len(), 3);
        assert_eq!(list.matching("ci-box"), Some("ci-*"));
        assert_eq!(list.matching("other"), Some("*"));
        assert!(ProtectList::default().is_empty());
    }
}
