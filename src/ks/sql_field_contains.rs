//! CONTAINS on a string attribute searches that value, not the document word
//! index. Separators in a case number remain significant within a term.
use crate::db::text_query::{parse_with, stop_word, Expr};

#[derive(Clone, Debug)]
pub enum FieldTerm {
    Term(regex::Regex),
    Mask(regex::Regex),
    Never,
}
pub type Pattern = Expr<FieldTerm>;

impl Pattern {
    pub fn matches(&self, text: &str) -> bool {
        self.evaluate(&|term| match term {
            FieldTerm::Term(re) => re.is_match(text),
            FieldTerm::Mask(re) => re
                .find_iter(text)
                .any(|s| !s.is_empty() && !stop_word(s.as_str())),
            FieldTerm::Never => false,
        })
    }
}
fn check_term(s: &str) -> Result<(), String> {
    if s.contains('!') && (!s.ends_with('!') || s[..s.len() - 1].contains('!')) {
        return Err(format!("CONTAINS syntax (727):{s}"));
    }
    Ok(())
}

/// List.AddCondition reports syntax errors immediately, using character
/// offsets in the KS string. Do not construct regexes or touch an index here.
pub(crate) fn list_context_error(text: &str) -> Result<[u16; 3], String> {
    const NO_TERMS: [u16; 3] = [7, u16::MAX, u16::MAX];
    if text.len() <= 8192 && text.trim_matches(' ').is_empty() {
        return Ok([0; 3]);
    }
    if text.len() <= 8192 && text.chars().all(char::is_alphanumeric) {
        return Ok(if stop_word(text) { NO_TERMS } else { [0; 3] });
    }
    // Keep SQL's parser and resource limits authoritative. Only the list
    // interface needs to distinguish an empty phrase from a searchable one.
    let searchable = |s: &str| {
        s.split(|c: char| c.is_whitespace() || c == ',')
            .any(|w| !w.is_empty() && !stop_word(w))
    };
    let mut has_term = false;
    let parsed = parse_with(text, |word, quoted| {
        has_term |= !quoted || searchable(word);
        check_term(word)
    });
    let pos = |byte: usize| text[..byte].chars().count() as u16;
    let syntax = parsed.err();
    match syntax.as_deref() {
        Some("CONTAINS syntax (726)") => return Ok(NO_TERMS),
        Some("CONTAINS syntax (720)") => {
            let quote = text.rfind('"').unwrap_or(0);
            return Ok(if !has_term && !searchable(&text[quote + 1..]) {
                NO_TERMS
            } else {
                [1, pos(quote), 1]
            });
        }
        Some("CONTAINS syntax (722)") if text.trim_start().starts_with('-') => {
            return Ok([3, pos(text.find('-').unwrap()), 1]);
        }
        Some("CONTAINS syntax (721)" | "CONTAINS syntax (724)") | None => {}
        Some(err) => {
            let Some(word) = err.strip_prefix("CONTAINS syntax (727):") else {
                return Err(err.to_owned());
            };
            return Ok([8, text.find(word).map(pos).unwrap_or(0), word.chars().count() as u16]);
        }
    }
    if !has_term {
        return Ok(NO_TERMS);
    }
    if let Some(first) = text.trim_start().strip_prefix('-') {
        return Ok([3, pos(text.len() - first.len() - 1), 1]);
    }
    if syntax.is_none() && !text.contains(['"', '-']) {
        return Ok([0; 3]);
    }

    // K5 highlights the expression boundary that lacks an operand. It
    // remembers the first conjunction (including the implicit one before
    // '%') rather than just the last character read by the SQL parser.
    let mut opening = Vec::new();
    let mut extra_close = false;
    let mut first_and = None;
    let mut first_or = None;
    let mut previous = None;
    let mut repeated = None;
    let mut missing = None;
    let mut operand = false;
    let mut minus = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => {
                let end = chars.find(|&(_, c)| c == '"').map_or(text.len(), |(i, _)| i);
                if !searchable(&text[at + 1..end]) {
                    missing.get_or_insert((at, 1));
                    operand = false;
                } else {
                    minus = None;
                    operand = true;
                }
            }
            '(' => {
                if operand {
                    first_and.get_or_insert((at, 0));
                }
                opening.push(at);
                operand = false;
            }
            ')' => {
                if let Some(start) = opening.pop() {
                    if !searchable(&text[start + 1..at]) {
                        missing.get_or_insert((start, 0));
                    }
                } else if extra_close {
                    return Ok([2, pos(at), 1]);
                } else {
                    extra_close = true;
                }
                operand = true;
            }
            '&' | '|' => {
                if let Some((prev, op)) = previous {
                    // A missing alternative before '&' is reported before
                    // processing the conjunction, even when both trail.
                    let trailing = text[at + 1..].trim().is_empty();
                    let mark = if trailing && !(op == '|' && c == '&') { at } else { prev };
                    repeated.get_or_insert((mark, 1));
                }
                previous = Some((at, c));
                operand = false;
                if c == '&' {
                    first_and.get_or_insert((at, 1));
                } else {
                    first_or.get_or_insert((at, 1));
                }
                continue;
            }
            '%' => {
                first_and.get_or_insert((at, 0));
                operand = false;
            }
            c if c.is_whitespace() || c == ',' => continue,
            _ => {
                while chars.peek().is_some_and(|&(_, c)| {
                    !c.is_whitespace() && !"&|(),\"%".contains(c)
                }) {
                    chars.next();
                }
                let end = chars.peek().map_or(text.len(), |&(i, _)| i);
                let word = &text[at..end];
                if stop_word(word) {
                    continue;
                }
                // A separated '-' expects another significant word. An
                // attached hyphen may be part of a name or case number.
                if word == "-" {
                    minus = Some(at);
                    operand = false;
                } else {
                    if operand {
                        first_and.get_or_insert((at, 0));
                    }
                    minus = None;
                    operand = true;
                }
            }
        }
        previous = None;
    }
    if extra_close {
        return Ok([2, pos(text.len()), 0]);
    }
    if !opening.is_empty() {
        return Ok([2, 0, 0]);
    }
    if let Some(at) = minus {
        return Ok([3, pos(at), 1]);
    }
    if syntax.is_none() && missing.is_none() {
        return Ok([0; 3]);
    }
    let (at, width) = repeated.or(first_and).or(first_or).or(missing).unwrap_or((text.len(), 0));
    Ok([5, pos(at), width])
}

fn term(s: &str, root: Option<&std::path::Path>) -> Result<FieldTerm, String> {
    check_term(s)?;
    let exact = s.ends_with('!');
    let s = s.strip_suffix('!').unwrap_or(s);
    if exact && s.contains(['*', '?']) {
        return Ok(FieldTerm::Never);
    }
    // The native attribute search drops punctuation around word markers
    // such as "$qq" and "$pe". Keep wildcard positions and punctuation
    // inside the word (case-number separators remain significant).
    let s = if let (Some(first), Some(last)) = (
        s.find(char::is_alphanumeric),
        s.rfind(char::is_alphanumeric),
    ) {
        let end = last + s[last..].chars().next().unwrap().len_utf8();
        let prefix = &s[..first];
        let suffix = &s[end..];
        let clean = |margin: &str, separators: &str| {
            if margin.chars().all(|c| c == '*' || separators.contains(c)) {
                margin.chars().filter(|c| *c == '*').collect::<String>()
            } else {
                margin.to_owned()
            }
        };
        format!(
            "{}{}{}",
            clean(prefix, "$#@_+."),
            &s[first..end],
            clean(suffix, "$_;:.")
        )
    } else {
        s.to_owned()
    };
    let edge = |c: char| c.is_alphanumeric() || matches!(c, '*' | '?');
    if !s.starts_with(edge) || !s.ends_with(edge) {
        return Ok(FieldTerm::Never);
    }
    let wildcard = s.contains(['*', '?']);
    let mask = if wildcard {
        regex::escape(&s)
            .replace(r"\*", r"[\p{L}\p{N}]*")
            .replace(r"\?", r"[\p{L}\p{N}]")
    } else if let Some(root) = root.filter(|_| !exact && s.chars().all(char::is_alphabetic)) {
        // The ! suffix requests just the original form. Use the same
        // per-database dictionary as the full-text search for other words.
        let forms = crate::db::morphology::load(root)?.forms(&s.to_uppercase().replace('Ё', "Е"));
        let mut alternatives = vec![regex::escape(&s)];
        alternatives.extend(forms.iter().map(|form| regex::escape(form)));
        format!("(?:{})", alternatives.join("|"))
    } else {
        regex::escape(&s)
    };
    let re = regex::RegexBuilder::new(&format!(r"\b{mask}\b"))
        .case_insensitive(true)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(if wildcard {
        FieldTerm::Mask(re)
    } else {
        FieldTerm::Term(re)
    })
}
pub fn parse(text: &str, root: Option<&std::path::Path>) -> Result<Pattern, String> {
    parse_with(text, |word, _| term(word, root))
}
