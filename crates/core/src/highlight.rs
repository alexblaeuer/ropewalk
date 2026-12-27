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
    /// The set that is there from the start: for the output of Cisco IOS XE.
    ///
    /// Many words mean a problem in one place and nothing in another, for
    /// example "0 input errors" or "directly connected". So the rules look at
    /// what is around a word, and the first one keeps others from matching.
    pub fn cisco_ios_xe() -> Self {
        let rule = |pattern: &str, text, bold| Rule {
            pattern: pattern.into(),
            regex: true,
            whole_word: true,
            text,
            bold,
            ..Rule::default()
        };
        // Text may follow directly, so these do not end like a word.
        let prompt = |pattern: &str, text, bold| Rule {
            whole_word: false,
            ..rule(pattern, Some(text), bold)
        };
        let plain = |parts: &[&str]| rule(&parts.join("|"), None, false);
        let severe = |parts: &[&str]| rule(&parts.join("|"), Some(Ink::BrightRed), true);
        let bad = |parts: &[&str]| rule(&parts.join("|"), Some(Ink::Red), false);
        let notice = |parts: &[&str]| rule(&parts.join("|"), Some(Ink::Yellow), false);
        let good = |parts: &[&str]| rule(&parts.join("|"), Some(Ink::Green), false);
        Self {
            // Always the same, so that it is recognised on another computer.
            id: Id::from_u128(0x3b7e_94c6_0d25_4f18_a6c1_72e9_5f0b_d843),
            name: "Cisco IOS XE".into(),
            rules: vec![
                // No colour: legends, headings and other harmless uses.
                plain(&[
                    r"[A-Z]{1,2}(?:/[a-z]+)? +- +(?:down|suspended|connected)",
                    r"^Switch# +(?:Role|Port)",
                    r"hold down",
                    r"interfaces down",
                    r"OK\?",
                    r"(?:directly|by|redistribute) connected",
                    r"connected (?:to|checks?|routes?|subnets)",
                    r"disable-connected-check",
                ]),
                // The prompt by its mode: configuration, privileged and user.
                prompt(r"^\w[\w.-]*\([a-z][\w/-]*\)#", Ink::BrightMagenta, true),
                prompt(r"^\w[\w.-]*#", Ink::Cyan, false),
                prompt(r"^\w[\w.-]*>", Ink::BrightBlue, false),
                // Log messages by their level: 0 to 2, 3 and 4.
                severe(&[
                    r"%(?-i:[A-Z][A-Z0-9_]*(?:-[A-Z0-9_]+)*-[0-2]-[A-Z0-9_]+)",
                    r"Traceback",
                ]),
                bad(&[r"%(?-i:[A-Z][A-Z0-9_]*(?:-[A-Z0-9_]+)*-3-[A-Z0-9_]+)"]),
                notice(&[r"%(?-i:[A-Z][A-Z0-9_]*(?:-[A-Z0-9_]+)*-4-[A-Z0-9_]+)"]),
                // Important, although their level is only 5.
                bad(&[
                    r"%(?-i:(?:AUTHMGR|DOT1X|MAB)-5-FAIL)",
                    r"%(?-i:ILPOWER-5-[A-Z_]*DENY[A-Z_]*)",
                ]),
                // Answers to a wrong command.
                bad(&[
                    r"% ?(?:Invalid|Incomplete|Ambiguous|Unrecognized|Unknown|Bad|Error)\b[^.]*",
                    r"% ?(?:Authorization failed|Access denied|Login invalid)",
                    r"(?:login|authentication|authorization) failed",
                ]),
                // Ports that are switched off or not plugged in.
                notice(&[
                    r"administratively down(?:, line protocol is down(?: \(disabled\))?|/down| +down)?",
                    r"admin down(?: +down)?",
                    r"(?:down, line protocol is )?down \((?:notconnect|disabled)\)",
                    r"notconnect",
                    // Only in the table of "show interfaces status", where a
                    // wide gap follows. Elsewhere, the word is harmless.
                    r"(?-i:disabled {3,})",
                    r"Operational Mode: down",
                    r"Secure-down",
                    r"(?:act|sus)/[li]shut",
                    r"^ +shutdown *$",
                ]),
                // Ports, channels and hardware with a problem.
                bad(&[
                    r"down",
                    r"err-disabled?",
                    r"suspended",
                    r"(?:hw-)?faulty",
                    r"(?:V-|Version )Mismatch",
                    r"Secure-shutdown",
                    r"Security Violation Count +: [1-9]\d*",
                    r"power-deny",
                    r"state: Unidirectional",
                    r"(?-i:\*[A-Z]+_Inc)",
                    r"inconsistent ports \(segments\) in the system : [1-9]\d*",
                    r"No Input Power",
                    r"(?-i:Bad|BKN)",
                    r"State: RED",
                    r"(?-i:Po\d+\((?:SD|RD)\))",
                    r"(?-i:[A-Z][A-Za-z]+[\d/]+\((?:D|s|I|f|down|susp)\))",
                ]),
                // Counters that are not 0.
                notice(&[
                    r"[1-9]\d* (?:(?:input|output) errors|CRC|frame|overrun|ignored)",
                    r"[1-9]\d* (?:runts|giants|throttles|underruns|collisions|late collision)",
                    r"[1-9]\d* (?:lost carrier|no carrier|output buffer failures)",
                    r"Total output drops: [1-9]\d*",
                ]),
                // Neighbours that are not up, the BGP ones only with their time.
                notice(&[
                    r"not-trunking",
                    r"Idle \(Admin\)",
                    r"(?:INIT|ATTEMPT|EXSTART|EXCHANGE|LOADING)/ *(?:DR|BDR|DROTHER|-)",
                    r"Init +unknown",
                ]),
                bad(&[
                    r"(?:never|\d+:\d\d:\d\d|\d+[ywdh]\d+[wdh]) +(?:Idle|Active|Connect|OpenSent|OpenConfirm) *$",
                    r"BGP state = (?:Idle|Active|Connect|OpenSent|OpenConfirm)",
                    r"Success rate is 0 percent",
                    r"Auth[cz] Failed",
                ]),
                good(&[
                    r"up|ok|good|(?-i:connected)",
                    r"FULL/ *(?:DR|BDR|DROTHER|-)",
                    r"2WAY/ *DROTHER",
                    r"LOADING to FULL",
                    r"Established, up",
                    r"Success rate is 100 percent",
                    r"Auth[cz] Success",
                    r"(?-i:(?:DATA|VOICE) +Auth)",
                    r"(?-i:trunking)",
                    r"Secure-up",
                    r"state: Bidirectional",
                    r"STANDBY HOT",
                    r"State: GREEN",
                    r"Clock is synchronized",
                    r"(?-i:Ready|FWD)",
                    r"(?-i:Po\d+\((?:SU|RU)\))",
                    r"(?-i:[A-Z][A-Za-z]+[\d/]+\((?:P|bndl)\))",
                ]),
                notice(&[
                    r"Success rate is \d+ percent",
                    r"State: YELLOW",
                    r"Clock is unsynchronized",
                    r"(?-i:Unprovisioned|Provisioned|Initializing)",
                    r"HA sync in progress",
                    r"(?-i:Unauth)",
                    r"(?-i:BLK|LRN|LIS)",
                ]),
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

/// What became of the included set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Included {
    Unchanged,
    /// Its name or its rules are different, maybe because of a new version.
    Changed,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restore {
    /// In place of the changed one, so that everything using it keeps it.
    Replace,
    /// Next to the changed one.
    Copy,
}

/// The included set with a name that no other set has.
fn included_for(sets: &[HighlightSet]) -> HighlightSet {
    let mut included = HighlightSet::cisco_ios_xe();
    let others = sets.iter().filter(|set| set.id != included.id);
    included.name = free_name(&included.name, others);
    included
}

fn free_name<'a>(name: &str, sets: impl Iterator<Item = &'a HighlightSet>) -> String {
    let taken: Vec<_> = sets.map(|set| set.name.trim().to_lowercase()).collect();
    let mut free = name.to_owned();
    let mut number = 2;
    while taken.contains(&free.to_lowercase()) {
        free = format!("{name} ({number})");
        number += 1;
    }
    free
}

pub fn included_state(sets: &[HighlightSet]) -> Included {
    let included = included_for(sets);
    match sets.iter().find(|set| set.id == included.id) {
        None => Included::Missing,
        Some(set) if *set == included => Included::Unchanged,
        Some(_) => Included::Changed,
    }
}

/// Brings back the included set as it is in this version. Other sets stay as
/// they are. Returns the ID of the restored set.
pub fn restore_included(sets: &mut Vec<HighlightSet>, how: Restore) -> Id {
    let mut included = included_for(sets);
    let at = sets.iter().position(|set| set.id == included.id);
    match (at, how) {
        (Some(at), Restore::Replace) => {
            let id = included.id;
            sets[at] = included;
            return id;
        }
        (Some(_), Restore::Copy) => {
            included.id = Id::new_v4();
            included.name = free_name(&HighlightSet::cisco_ios_xe().name, sets.iter());
        }
        (None, _) => {}
    }
    let id = included.id;
    sets.push(included);
    id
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
    use std::sync::LazyLock;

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

    /// The matches in a line with the first letter of their colour, "-" for none.
    fn cisco(line: &str) -> Vec<String> {
        static SET: LazyLock<Highlighter> =
            LazyLock::new(|| HighlightSet::cisco_ios_xe().compile().unwrap());
        let matches = SET.find(line).into_iter();
        let shown = matches.filter_map(|m| {
            let color = match SET.look(m.rule).text? {
                Ink::BrightRed => "R",
                Ink::Red => "r",
                Ink::Yellow => "y",
                Ink::Green => "g",
                Ink::BrightMagenta => "config",
                Ink::Cyan => "privileged",
                Ink::BrightBlue => "user",
                other => panic!("{other:?}"),
            };
            Some(format!("{color}:{}", &line[m.range]))
        });
        shown.collect()
    }

    #[test]
    fn the_included_set_colours_cisco_output() {
        for (line, expected) in [
            // Interfaces
            (
                "Ethernet0/1            10.1.0.1        YES manual up                    up      ",
                &["g:up", "g:up"][..],
            ),
            (
                "Ethernet0/3            unassigned      YES unset  administratively down down    ",
                &["y:administratively down down"],
            ),
            (
                "Ethernet0/3 is administratively down, line protocol is down ",
                &["y:administratively down, line protocol is down"],
            ),
            (
                "Et0/3                          admin down     down     ",
                &["y:admin down     down"],
            ),
            (
                "Gi1/0/1 is up, line protocol is up (connected) ",
                &["g:up", "g:up", "g:connected"],
            ),
            (
                "Gi1/0/2 is down, line protocol is down (notconnect) ",
                &["y:down, line protocol is down (notconnect)"],
            ),
            (
                "Gi1/0/3 is down, line protocol is down (err-disabled) ",
                &["r:down", "r:down", "r:err-disabled"],
            ),
            (
                "Gi1/0/4   printer            notconnect   20           auto   auto",
                &["y:notconnect"],
            ),
            (" shutdown", &["y: shutdown"]),
            (
                "     12 input errors, 7 CRC, 0 frame, 0 overrun, 0 ignored",
                &["y:12 input errors", "y:7 CRC"],
            ),
            (
                "  Input queue: 0/75/0/0 (size/max/drops/flushes); Total output drops: 105",
                &["y:Total output drops: 105"],
            ),
            (
                "10     Po10(SU)        LACP      Gi1/0/1(P)  Gi1/0/2(s)",
                &["g:Po10(SU)", "g:Gi1/0/1(P)", "r:Gi1/0/2(s)"],
            ),
            // Log
            (
                "*Dec 27 11:05:40.987: %LINK-3-UPDOWN: Interface Ethernet0/2, changed state to down",
                &["r:%LINK-3-UPDOWN", "r:down"],
            ),
            (
                "*Dec 27 11:05:41: %LINEPROTO-5-UPDOWN: Interface Ethernet0/1, changed state to up",
                &["g:up"],
            ),
            (
                "%SYS-SP-2-MALLOCFAIL: Memory allocation of 9 bytes",
                &["R:%SYS-SP-2-MALLOCFAIL"],
            ),
            (
                "%CDP-4-NATIVE_VLAN_MISMATCH: Native VLAN mismatch",
                &["y:%CDP-4-NATIVE_VLAN_MISMATCH"],
            ),
            // Neighbours
            (
                "10.0.0.3          0   FULL/  -        00:00:32    10.1.0.6        Ethernet0/2",
                &["g:FULL/  -"],
            ),
            (
                "10.0.0.4          1   EXSTART/DR      00:00:32    10.1.0.9        Ethernet0/3",
                &["y:EXSTART/DR"],
            ),
            (
                "10.10.14.4      4        65001       0       0        1    0    0 never    Idle",
                &["r:never    Idle"],
            ),
            (
                "10.0.0.10       4        65009 269305  942614 512185    0    0 1y10w     Idle (Admin) ",
                &["y:Idle (Admin)"],
            ),
            (
                "  BGP state = Established, up for 38w4d",
                &["g:Established, up"],
            ),
            // Hardware
            (
                "1A  PWR-C1-715WAC       LIT11111111  OK              Good     Good     715",
                &["g:OK", "g:Good", "g:Good"],
            ),
            (
                "2B  PWR-C1-715WAC       DCB22222222  No Input Power  Bad      Bad      715",
                &["r:No Input Power", "r:Bad", "r:Bad"],
            ),
            ("Temperature State: GREEN", &["g:State: GREEN"]),
            // Prompts
            ("switch1>", &["user:switch1>"]),
            ("switch1#", &["privileged:switch1#"]),
            ("sw-up.lab#show interfaces", &["privileged:sw-up.lab#"]),
            ("switch1(config)#", &["config:switch1(config)#"]),
            (
                "switch1(config-if-range)#shutdown",
                &["config:switch1(config-if-range)#"],
            ),
            // Switches
            (
                "Gi1/0/1             Root BKN*20000     128.1    P2p Bound(PVST) *PVST_Inc ",
                &["r:BKN", "r:*PVST_Inc"],
            ),
            (
                "Gi1/0/2             Altn BLK 4         128.2    P2p ",
                &["y:BLK"],
            ),
            (
                "Number of inconsistent ports (segments) in the system : 2",
                &["r:inconsistent ports (segments) in the system : 2"],
            ),
            (
                "Port Status                : Secure-down",
                &["y:Secure-down"],
            ),
            ("Port Status                : Secure-up", &["g:Secure-up"]),
            (
                "Port Status                : Secure-shutdown",
                &["r:Secure-shutdown"],
            ),
            (
                "Security Violation Count   : 3",
                &["r:Security Violation Count   : 3"],
            ),
            (
                "Gi1/0/1     on               802.1q         trunking      1",
                &["g:trunking"],
            ),
            (
                "Gi1/0/2     auto             802.1q         not-trunking  1",
                &["y:not-trunking"],
            ),
            (
                "Gi1/0/3   auto   power-deny 0.0     n/a                 n/a   30.0",
                &["r:power-deny"],
            ),
            (
                "Gi1/0/26     005a.12cd.3567 N/A     UNKNOWN Unauth    0A0A1DFE00001F8D160101FF",
                &["y:Unauth"],
            ),
            (
                "Gi1/0/27     005a.12cd.3568 mab     VOICE   Auth      0A0A1DFE00001F8D160101FE",
                &["g:VOICE   Auth"],
            ),
            (
                "%AUTHMGR-5-FAIL: Authorization failed for client",
                &["r:%AUTHMGR-5-FAIL", "r:Authorization failed"],
            ),
            (
                "Current bidirectional state: Bidirectional",
                &["g:state: Bidirectional"],
            ),
            (
                " 2       Member   0000.0000.0000     0      V03     V-Mismatch",
                &["r:V-Mismatch"],
            ),
            (
                " 2       Member   0000.0000.0000     0      V03     Initializing",
                &["y:Initializing"],
            ),
            (
                "20   guests                           act/lshut",
                &["y:act/lshut"],
            ),
            // Commands
            (
                "% Invalid input detected at '^' marker.",
                &["r:% Invalid input detected at '^' marker"],
            ),
            (
                "Success rate is 100 percent (5/5), round-trip min/avg/max = 1/1/2 ms",
                &["g:Success rate is 100 percent"],
            ),
            (
                "Success rate is 80 percent (4/5), round-trip min/avg/max = 1/1/2 ms",
                &["y:Success rate is 80 percent"],
            ),
            (
                "Success rate is 0 percent (0/5)",
                &["r:Success rate is 0 percent"],
            ),
        ] {
            assert_eq!(cisco(line), expected, "{line}");
        }
    }

    /// Each command has its own words for a port that is switched off.
    #[test]
    fn the_included_set_shows_a_shut_down_port_in_yellow_everywhere() {
        for line in [
            "Et0/3                           disabled     1            full   auto 10/100/1000BaseTX",
            "Twe1/0/2     Device 2           disabled     routed       auto   auto 10/100/1000BaseTX SFP",
            "Et0/3                          admin down     down     ",
            "Ethernet0/3            unassigned      YES unset  administratively down down    ",
            "Ethernet0/3 is administratively down, line protocol is down (disabled) ",
            "Ethernet0/3 is administratively down, line protocol is down",
            "Operational Mode: down",
            "Port Status                : Secure-down",
            "%LINK-5-CHANGED: Interface Ethernet0/3, changed state to administratively down",
            " shutdown",
        ] {
            let found = cisco(line);
            assert_eq!(found.len(), 1, "{line}: {found:?}");
            assert!(found[0].starts_with("y:"), "{line}: {found:?}");
        }
    }

    #[test]
    fn the_included_set_leaves_harmless_words_alone() {
        for line in [
            "Interface              IP-Address      OK? Method Status                Protocol",
            "     0 input errors, 0 CRC, 0 frame, 0 overrun, 0 ignored",
            "     0 output errors, 0 collisions, 2 interface resets",
            "     0 lost carrier, 0 no carrier",
            "  Input queue: 0/75/0/0 (size/max/drops/flushes); Total output drops: 0",
            "  ARP type: ARPA, ARP Timeout 04:00:00",
            "  Invalid after 0 seconds, hold down 0, flushed after 0",
            "Codes: L - local, C - connected, S - static, R - RIP, M - mobile, B - BGP",
            "C        10.1.0.0/30 is directly connected, Ethernet0/1",
            "Flags:  D - down        P/bndl - bundled in port-channel",
            "        I - stand-alone s/susp - suspended",
            "CPU utilization for five seconds: 2%/0%; one minute: 1%; five minutes: 0%",
            "*Dec 27 11:05:39.814: %SYS-5-CONFIG_I: Configured from console by admin on vty0",
            " no shutdown",
            "Number of inconsistent ports (segments) in the system : 0",
            "Security Violation Count   : 0",
            "Current bidirectional state: Unknown",
            "Negotiation of Trunking: On",
            "Switch#   Role    Mac Address     Priority Version  State",
            "Switch#  Port 1     Port 2           Port 1   Port 2",
            "  1 pkts -> 2 pkts, #pkts encaps: 3",
            "Administrative Native VLAN tagging: disabled",
            "  Internet protocol processing disabled",
            " interfaces down        : 1",
            "Administrative Trunking Encapsulation: negotiate",
            "ErrDisable Reason            Timer Status",
            "bpduguard                    Disabled",
            "1002 fddi-default                     act/unsup ",
            "  OSPF Connected prefix suppression: Enabled",
            " permit tcp any any established",
            "    Console logging: level debugging, 181 messages logged, xml disabled,",
            "show running-config",
        ] {
            assert_eq!(cisco(line), [""; 0], "{line}");
        }
    }

    fn own(name: &str) -> HighlightSet {
        HighlightSet {
            id: Id::new_v4(),
            name: name.into(),
            rules: vec![rule("mine")],
        }
    }

    #[test]
    fn a_deleted_included_set_comes_back() {
        let mine = own("Mine");
        let mut sets = vec![mine.clone()];
        assert_eq!(included_state(&sets), Included::Missing);
        for how in [Restore::Replace, Restore::Copy] {
            let mut sets = sets.clone();
            restore_included(&mut sets, how);
            assert_eq!(sets, [mine.clone(), HighlightSet::cisco_ios_xe()]);
            assert_eq!(included_state(&sets), Included::Unchanged);
        }
        sets.clear();
        restore_included(&mut sets, Restore::Replace);
        assert_eq!(sets, [HighlightSet::cisco_ios_xe()]);
    }

    #[test]
    fn a_changed_or_renamed_included_set_is_replaced_or_kept() {
        let original = HighlightSet::cisco_ios_xe();
        let mut other_rules = original.clone();
        other_rules.rules.remove(0);
        let mut renamed = original.clone();
        renamed.name = "Switches".into();
        for changed in [other_rules, renamed] {
            let before = vec![changed.clone(), own("Mine")];
            assert_eq!(included_state(&before), Included::Changed);

            let mut sets = before.clone();
            assert_eq!(restore_included(&mut sets, Restore::Replace), original.id);
            assert_eq!(sets, [original.clone(), before[1].clone()]);

            let mut sets = before.clone();
            let id = restore_included(&mut sets, Restore::Copy);
            assert_eq!(sets[..2], before);
            assert_eq!((sets[2].id, sets.len()), (id, 3));
            assert_ne!(id, original.id);
            assert_eq!(sets[2].rules, original.rules);
            compile_sets(sets).unwrap();
        }
    }

    #[test]
    fn a_restored_set_gets_a_free_name() {
        let before = vec![own(" cisco ios xe "), own("Cisco IOS XE (2)")];
        let mut sets = before.clone();
        restore_included(&mut sets, Restore::Replace);
        assert_eq!(sets[..2], before);
        assert_eq!(sets[2].name, "Cisco IOS XE (3)");
        // The other name is no change that could be restored.
        assert_eq!(included_state(&sets), Included::Unchanged);
        compile_sets(sets).unwrap();
    }

    #[test]
    fn sets_need_different_names() {
        let (mut a, b) = (HighlightSet::cisco_ios_xe(), HighlightSet::cisco_ios_xe());
        let error = |a: &HighlightSet| compile_sets(vec![a.clone(), b.clone()]).err();
        assert_eq!(error(&a), Some(SetError::SameId));
        a.id = Id::new_v4();
        assert_eq!(error(&a), Some(SetError::SameName));
        a.name = "Other".into();
        assert_eq!(error(&a), None);
    }
}
