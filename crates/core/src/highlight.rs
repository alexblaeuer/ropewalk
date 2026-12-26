//! Highlight sets: rules that say which words get which colours.

use std::ops::Range;
use std::sync::Arc;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::text::is_plain;
use crate::tree::Id;

pub const MAX_RULES: usize = 100;
const MAX_NAME_CHARS: usize = 100;
const MAX_PATTERN_BYTES: usize = 1000;
/// Memory for one compiled expression.
const MAX_COMPILED: usize = 1024 * 1024;

/// One of the 16 basic colours of the terminal, so that it fits every scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ink {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    BrightBlack,
    BrightRed,
    BrightGreen,
    BrightYellow,
    BrightBlue,
    BrightMagenta,
    BrightCyan,
    BrightWhite,
}

impl Ink {
    /// In the order of their numbers.
    pub const ALL: [Self; 16] = [
        Self::Black,
        Self::Red,
        Self::Green,
        Self::Yellow,
        Self::Blue,
        Self::Magenta,
        Self::Cyan,
        Self::White,
        Self::BrightBlack,
        Self::BrightRed,
        Self::BrightGreen,
        Self::BrightYellow,
        Self::BrightBlue,
        Self::BrightMagenta,
        Self::BrightCyan,
        Self::BrightWhite,
    ];

    pub fn number(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub pattern: String,
    /// The pattern is a regular expression, not plain text.
    #[serde(default)]
    pub regex: bool,
    #[serde(default)]
    pub whole_word: bool,
    #[serde(default)]
    pub match_case: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Ink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Ink>,
    #[serde(default)]
    pub bold: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RuleError {
    #[error("Enter a text to look for.")]
    Empty,
    #[error("This text is too long.")]
    TooLong,
    #[error("The text must be a single line without control characters.")]
    NotPlain,
    #[error("This expression is not valid: {0}.")]
    Invalid(String),
    #[error("This expression is too large.")]
    TooLarge,
    #[error("This expression matches empty text, so it would match everywhere.")]
    MatchesNothing,
}

impl Rule {
    fn compile(&self) -> Result<Regex, RuleError> {
        if self.pattern.is_empty() {
            return Err(RuleError::Empty);
        }
        if self.pattern.len() > MAX_PATTERN_BYTES {
            return Err(RuleError::TooLong);
        }
        if !is_plain(&self.pattern) {
            return Err(RuleError::NotPlain);
        }
        let build = |pattern: &str| {
            RegexBuilder::new(pattern)
                .case_insensitive(!self.match_case)
                .size_limit(MAX_COMPILED)
                .build()
                .map_err(|error| match error {
                    regex::Error::CompiledTooBig(_) => RuleError::TooLarge,
                    error => RuleError::Invalid(reason(&error)),
                })
        };
        let pattern = if self.regex {
            // First on its own: something like "a)(b" must not become valid
            // through what is put around it.
            if build(&self.pattern)?.is_match("") {
                return Err(RuleError::MatchesNothing);
            }
            self.pattern.clone()
        } else {
            regex::escape(&self.pattern)
        };
        if self.whole_word {
            // Unlike \b, these also work next to a sign such as "[".
            build(&format!(r"\b{{start-half}}(?:{pattern})\b{{end-half}}"))
        } else {
            build(&pattern)
        }
    }

    pub fn check(&self) -> Result<(), RuleError> {
        self.compile().map(drop)
    }
}

/// The last line of the message says what is wrong. The lines before repeat
/// the expression.
fn reason(error: &regex::Error) -> String {
    let text = error.to_string();
    let last = text.lines().last().unwrap_or_default().trim();
    last.trim_start_matches("error: ")
        .trim_end_matches('.')
        .to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HighlightSet {
    pub id: Id,
    pub name: String,
    #[serde(default, rename = "rule", skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SetError {
    #[error("Enter a name for the highlight set.")]
    NoName,
    #[error("The name is too long or has characters that cannot be shown.")]
    BadName,
    #[error("Another highlight set has the same name.")]
    SameName,
    #[error("Two highlight sets have the same ID.")]
    SameId,
    #[error("A highlight set can have at most {MAX_RULES} rules.")]
    TooManyRules,
    #[error("Rule {number}: {error}")]
    Rule { number: usize, error: RuleError },
}

impl HighlightSet {
    /// The set that is there from the start.
    pub fn common() -> Self {
        let rule = |pattern: &str, text, bold| Rule {
            pattern: pattern.into(),
            regex: true,
            whole_word: true,
            text: Some(text),
            bold,
            ..Rule::default()
        };
        Self {
            // Always the same, so that it is recognised on another computer.
            id: Id::from_u128(0x8f0c_52d1_6b1e_4c37_9a44_1d5e_70c3_b2a6),
            name: "Common".into(),
            rules: vec![
                rule(
                    "critical|crit|fatal|panic|emergency|emerg|alert",
                    Ink::BrightRed,
                    true,
                ),
                rule(
                    "errors?|err|fail(?:s|ed|ure|ures)?|denied|refused|unreachable|down",
                    Ink::Red,
                    false,
                ),
                rule(
                    "warnings?|warn|timeout|timed out|degraded",
                    Ink::Yellow,
                    false,
                ),
                rule(
                    "ok|up|success(?:ful|fully)?|succeeded|passed|running|online",
                    Ink::Green,
                    false,
                ),
            ],
        }
    }

    pub fn compile(&self) -> Result<Highlighter, SetError> {
        if self.name.trim().is_empty() {
            return Err(SetError::NoName);
        }
        if self.name.chars().count() > MAX_NAME_CHARS || !is_plain(&self.name) {
            return Err(SetError::BadName);
        }
        if self.rules.len() > MAX_RULES {
            return Err(SetError::TooManyRules);
        }
        let mut rules = Vec::with_capacity(self.rules.len());
        for (at, rule) in self.rules.iter().enumerate() {
            let regex = rule.compile().map_err(|error| SetError::Rule {
                number: at + 1,
                error,
            })?;
            rules.push((regex, Look::new(rule)));
        }
        Ok(Highlighter { rules })
    }
}

/// A set together with its compiled rules.
#[derive(Debug, Clone)]
pub struct ReadySet {
    pub set: HighlightSet,
    pub highlighter: Arc<Highlighter>,
}

/// Checks all sets together, as they are in the file.
pub fn compile_sets(sets: Vec<HighlightSet>) -> Result<Vec<ReadySet>, SetError> {
    let mut ready: Vec<ReadySet> = Vec::with_capacity(sets.len());
    for set in sets {
        let highlighter = Arc::new(set.compile()?);
        for ReadySet { set: other, .. } in &ready {
            if other.id == set.id {
                return Err(SetError::SameId);
            }
            if other.name.trim().to_lowercase() == set.name.trim().to_lowercase() {
                return Err(SetError::SameName);
            }
        }
        ready.push(ReadySet { set, highlighter });
    }
    Ok(ready)
}

/// What a rule does to the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Look {
    pub text: Option<Ink>,
    pub background: Option<Ink>,
    pub bold: bool,
}

impl Look {
    fn new(rule: &Rule) -> Self {
        Self {
            text: rule.text,
            background: rule.background,
            bold: rule.bold,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Bytes in the line.
    pub range: Range<usize>,
    /// Which rule, counted from 0.
    pub rule: usize,
}

/// A set that is ready to use.
#[derive(Debug)]
pub struct Highlighter {
    rules: Vec<(Regex, Look)>,
}

impl Highlighter {
    /// Matches in a single line, from left to right and without overlaps.
    /// Where two rules match the same text, the first rule wins.
    pub fn find(&self, line: &str) -> Vec<Match> {
        let mut found: Vec<Match> = Vec::new();
        for (rule, (regex, _)) in self.rules.iter().enumerate() {
            let before = found.len();
            for range in regex.find_iter(line).map(|m| m.range()) {
                let free = |other: &Match| {
                    other.range.end <= range.start || range.end <= other.range.start
                };
                if !range.is_empty() && found[..before].iter().all(free) {
                    found.push(Match { range, rule });
                }
            }
        }
        found.sort_unstable_by_key(|found| found.range.start);
        found
    }

    pub(crate) fn look(&self, rule: usize) -> Look {
        self.rules[rule].1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(pattern: &str) -> Rule {
        Rule {
            pattern: pattern.into(),
            ..Rule::default()
        }
    }

    fn found(rules: &[Rule], line: &str) -> Vec<(String, usize)> {
        let set = HighlightSet {
            id: Id::new_v4(),
            name: "test".into(),
            rules: rules.to_vec(),
        };
        let matches = set.compile().unwrap().find(line);
        matches
            .into_iter()
            .map(|m| (line[m.range].to_owned(), m.rule))
            .collect()
    }

    #[test]
    fn plain_text_is_not_an_expression() {
        assert_eq!(found(&[rule("a.c")], "abc a.c"), [("a.c".into(), 0)]);
        let expression = Rule {
            regex: true,
            ..rule("a.c")
        };
        assert_eq!(found(&[expression], "abc a.c").len(), 2);
    }

    #[test]
    fn whole_words_and_case() {
        let word = Rule {
            whole_word: true,
            ..rule("down")
        };
        assert_eq!(
            found(&[word], "Down download down."),
            [("Down".into(), 0), ("down".into(), 0)]
        );
        let sign = Rule {
            whole_word: true,
            match_case: true,
            ..rule("[OK]")
        };
        assert_eq!(found(&[sign], "x [OK] [ok] a[OK]").len(), 1);
    }

    #[test]
    fn the_first_rule_wins() {
        let rules = [rule("link down"), rule("down")];
        assert_eq!(
            found(&rules, "down: link down"),
            [("down".into(), 1), ("link down".into(), 0)]
        );
    }

    #[test]
    fn refuses_bad_expressions() {
        let check = |pattern: &str| {
            Rule {
                regex: true,
                whole_word: true,
                ..rule(pattern)
            }
            .check()
        };
        assert_eq!(check(""), Err(RuleError::Empty));
        assert!(matches!(check("a)(b"), Err(RuleError::Invalid(_))));
        assert_eq!(check("x*"), Err(RuleError::MatchesNothing));
        assert_eq!(check("(a{1000}){1000}"), Err(RuleError::TooLarge));
        assert_eq!(check(&"a".repeat(2000)), Err(RuleError::TooLong));
        let error = check("(ab").unwrap_err().to_string();
        assert_eq!(error, "This expression is not valid: unclosed group.");
    }

    #[test]
    fn the_included_set_is_valid() {
        let set = HighlightSet::common();
        set.compile().unwrap();
        let line = "link is DOWN, 3 errors, service up, upper download";
        let found = found(&set.rules, line);
        let words: Vec<_> = found.iter().map(|(word, _)| word.as_str()).collect();
        assert_eq!(words, ["DOWN", "errors", "up"]);
    }

    #[test]
    fn sets_need_different_names() {
        let (mut a, b) = (HighlightSet::common(), HighlightSet::common());
        let error = |a: &HighlightSet| compile_sets(vec![a.clone(), b.clone()]).err();
        assert_eq!(error(&a), Some(SetError::SameId));
        a.id = Id::new_v4();
        assert_eq!(error(&a), Some(SetError::SameName));
        a.name = "Other".into();
        assert_eq!(error(&a), None);
    }
}
