//! K-SQL CONTAINS shares a grammar and error numbers across string attributes
//! and document text. Their tokenization and execution plans are different.
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Clone, Debug)]
pub enum Expr<T> {
    Term(T),
    All(Vec<Expr<T>>),
    Any(Vec<Expr<T>>),
    Not(Box<Expr<T>>),
    Never,
}

impl<T> Expr<T> {
    pub(crate) fn evaluate(&self, matches: &impl Fn(&T) -> bool) -> bool {
        match self {
            Self::Term(t) => matches(t),
            Self::All(items) => items.iter().all(|p| p.evaluate(matches)),
            Self::Any(items) => items.iter().any(|p| p.evaluate(matches)),
            Self::Not(item) => !item.evaluate(matches),
            Self::Never => false,
        }
    }
}

pub(crate) fn parse_with<T: Clone>(
    text: &str,
    mut make: impl FnMut(&str, bool) -> Result<T, String>,
) -> Result<Expr<T>, String> {
    const ERROR: &str = "CONTAINS syntax (722)";
    if text.len() > 8192 {
        return Err("CONTAINS query size limit".into());
    }
    #[derive(Clone)]
    enum Token<T> {
        Value(T),
        And,
        Or,
        Not,
        Open,
        Close,
    }
    let mut tokens = Vec::new();
    let mut input = text.chars().peekable();
    while let Some(ch) = input.next() {
        let token = match ch {
            c if c.is_whitespace() || c == ',' => continue,
            '&' => Token::And,
            '|' => Token::Or,
            '(' => Token::Open,
            ')' => Token::Close,
            '%' => Token::Not,
            '"' => {
                let mut phrase = String::new();
                let mut closed = false;
                for c in input.by_ref() {
                    if c == '"' {
                        closed = true;
                        break;
                    }
                    phrase.push(c);
                }
                if !closed {
                    return Err("CONTAINS syntax (720)".into());
                }
                if stop_word(&phrase) {
                    continue;
                }
                Token::Value(make(&phrase, true)?)
            }
            c => {
                let mut word = c.to_string();
                while input
                    .peek()
                    .is_some_and(|c| !c.is_whitespace() && !"&|(),\"%".contains(*c))
                {
                    word.push(input.next().unwrap());
                }
                // Case-number separators are part of the word. Other punctuation
                // can precede a new mask ("*.*"), but remains significant inside
                // a literal ("10.12.2024"). A bare mark is not a search term.
                let margin = |c: char| {
                    !c.is_alphanumeric() && !matches!(c, '*' | '?' | '!' | '-' | '/' | '\\')
                };
                if !word.contains(|c: char| c.is_alphanumeric() || matches!(c, '*' | '?' | '!')) {
                    continue;
                }
                let mut start = 0;
                for (i, c) in word
                    .char_indices()
                    .chain(std::iter::once((word.len(), '\0')))
                {
                    if i != word.len() && !(matches!(c, '*' | '?') && word[..i].ends_with(margin)) {
                        continue;
                    }
                    let term = word[start..i].trim_matches(margin);
                    start = i;
                    // AND, OR and the corresponding Russian words are discarded
                    // stop words. Only &, | and % are boolean operators in K5.
                    if term.is_empty() || stop_word(term) {
                        continue;
                    }
                    if term.starts_with('-') && tokens.is_empty() {
                        return Err(ERROR.into());
                    }
                    if term == "!" {
                        return Err("CONTAINS syntax (727):!".into());
                    }
                    tokens.push(Token::Value(make(term, false)?));
                    if tokens.len() > 256 {
                        return Err("CONTAINS token limit".into());
                    }
                }
                continue;
            }
        };
        tokens.push(token);
        if tokens.len() > 256 {
            return Err("CONTAINS token limit".into());
        }
    }
    fn atom<T: Clone>(
        tokens: &[Token<T>],
        at: &mut usize,
        depth: usize,
    ) -> Result<Expr<T>, String> {
        if depth > 24 {
            return Err("CONTAINS nesting limit".into());
        }
        let token = tokens.get(*at).ok_or("CONTAINS syntax (724)")?.clone();
        *at += 1;
        match token {
            Token::Value(p) => Ok(Expr::Term(p)),
            Token::Not => Ok(Expr::Not(Box::new(atom(tokens, at, depth + 1)?))),
            Token::Open => {
                let p = expression(tokens, at, depth + 1)?;
                if !matches!(tokens.get(*at), Some(Token::Close)) {
                    return Err("CONTAINS syntax (721)".into());
                }
                *at += 1;
                Ok(p)
            }
            Token::Close => Err("CONTAINS syntax (721)".into()),
            _ => Err("CONTAINS syntax (724)".into()),
        }
    }
    // In a K5 context expression alternatives bind more tightly than
    // conjunction. This is separate from the precedence of SQL AND/OR.
    fn alternatives<T: Clone>(
        tokens: &[Token<T>],
        at: &mut usize,
        depth: usize,
    ) -> Result<Expr<T>, String> {
        let mut values = vec![atom(tokens, at, depth)?];
        while matches!(tokens.get(*at), Some(Token::Or)) {
            *at += 1;
            values.push(atom(tokens, at, depth)?);
        }
        Ok(if values.len() == 1 {
            values.pop().unwrap()
        } else {
            Expr::Any(values)
        })
    }
    fn expression<T: Clone>(
        tokens: &[Token<T>],
        at: &mut usize,
        depth: usize,
    ) -> Result<Expr<T>, String> {
        let mut values = vec![alternatives(tokens, at, depth)?];
        loop {
            match tokens.get(*at) {
                Some(Token::And) => *at += 1,
                Some(Token::Value(_) | Token::Open | Token::Not) => {}
                _ => break,
            }
            values.push(alternatives(tokens, at, depth)?);
        }
        Ok(if values.len() == 1 {
            values.pop().unwrap()
        } else {
            Expr::All(values)
        })
    }
    if text.is_empty() {
        return Ok(Expr::Never);
    }
    if !tokens.iter().any(|t| matches!(t, Token::Value(_))) {
        return Err("CONTAINS syntax (726)".into());
    }
    let mut at = 0;
    let pattern = expression(&tokens, &mut at, 0)?;
    if at != tokens.len() {
        return Err(if tokens[at..]
            .iter()
            .any(|t| matches!(t, Token::Close | Token::Open))
        {
            "CONTAINS syntax (721)"
        } else {
            ERROR
        }
        .into());
    }
    Ok(pattern)
}
pub(crate) fn stop_word(s: &str) -> bool {
    static WORDS: std::sync::OnceLock<std::collections::HashSet<&'static str>> =
        std::sync::OnceLock::new();
    WORDS
        .get_or_init(|| include_str!("ks_index_stopwords.txt").lines().collect())
        .contains(s.to_uppercase().as_str())
}

pub fn words(text: &str) -> Vec<String> {
    // Inline formatting controls are zero-width, unlike paragraph boundaries.
    let text: String = text
        .chars()
        .filter(|c| !matches!(c, '\0' | '\x01'))
        .collect();
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_uppercase().replace('Ё', "Е"))
        .collect()
}

#[derive(Clone, Debug)]
pub struct Word {
    text: String,
    mask: Option<regex::Regex>,
    forms: BTreeSet<String>,
}
impl Word {
    pub fn literal(text: String) -> Self {
        Self {
            text,
            mask: None,
            forms: BTreeSet::new(),
        }
    }

    fn compile(raw: &str, root: &Path) -> Result<Self, String> {
        let exact = raw.ends_with('!');
        let s = raw.strip_suffix('!').unwrap_or(raw);
        if s.contains('!') {
            return Err(format!("CONTAINS syntax (727):{raw}"));
        }
        let text = s.to_uppercase().replace('Ё', "Е");
        let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(&text);
        if bad || bytes.len() > 32 {
            return Err("invalid context word (up to 32 CP1251 bytes)".into());
        }
        let mut word = Self::literal(text);
        if !exact && word.text.contains(['*', '?']) {
            let pattern = regex::escape(&word.text)
                .replace(r"\*", ".*")
                .replace(r"\?", ".");
            word.mask =
                Some(regex::Regex::new(&format!(r"\A{pattern}\z")).map_err(|e| e.to_string())?);
        } else if !exact && !word.text.is_empty() && word.text.chars().all(char::is_alphabetic) {
            word.forms = super::morphology::load(root)?.forms(&word.text);
        }
        Ok(word)
    }

    pub fn matches(&self, token: &str) -> bool {
        self.text == token
            || self.forms.contains(token)
            || self.mask.as_ref().is_some_and(|mask| mask.is_match(token))
    }

    fn literal_prefix_len(&self) -> usize {
        self.text.find(['*', '?']).unwrap_or(self.text.len())
    }

    // Only the literal part before the first wildcard is an index seek key.
    // For morphology there can be more than one stem. Test every returned
    // dictionary word against the original expression before reading its OIDs.
    pub(super) fn seeks(&self) -> Vec<(String, bool)> {
        if self.mask.is_some() {
            return vec![(
                self.text.split(['*', '?']).next().unwrap_or("").to_string(),
                true,
            )];
        }
        if self.forms.len() > 1 {
            return super::morphology::prefixes(&self.forms)
                .into_iter()
                .map(|s| (s, true))
                .collect();
        }
        vec![(self.text.clone(), false)]
    }
}

#[derive(Clone, Debug)]
pub enum Term {
    Word(Word),
    Phrase(Vec<Word>),
}
pub type Query = Expr<Term>;

pub fn parse_at(text: &str, root: &Path) -> Result<Query, String> {
    parse_with(text, |term, quoted| {
        if !quoted {
            return Word::compile(term, root).map(Term::Word);
        }
        let words = term
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '*' | '?' | '!'))
            .filter(|s| !s.is_empty() && !stop_word(s))
            .map(|w| Word::compile(w, root))
            .collect::<Result<Vec<_>, _>>()?;
        if words.is_empty() {
            return Err("CONTAINS syntax (726)".into());
        }
        if words.len() > 256 {
            return Err("CONTAINS phrase token limit".into());
        }
        Ok(Term::Phrase(words))
    })
}

type Ids = BTreeSet<u32>;

impl Query {
    /// Necessary byte prefixes for a volume without a word index. Any one
    /// positive conjunct can narrow an AND. Every OR branch must be covered.
    /// Phrase tokenization differs from indexing, so keep its full check.
    pub(super) fn scan_prefixes(
        &self,
        cached_len: &impl Fn(&[u8]) -> Option<usize>,
    ) -> Option<Vec<Vec<u8>>> {
        let mut keys = match self {
            Self::Term(Term::Word(word)) => {
                let mut out = Vec::new();
                for (prefix, _) in word.seeks() {
                    let (key, _, invalid) = encoding_rs::WINDOWS_1251.encode(&prefix);
                    if invalid || key.len() < 3 {
                        return None;
                    }
                    out.push(key.into_owned());
                }
                out
            }
            Self::All(terms) => {
                // Prefer a complete cached candidate list to another full
                // archive scan. On a miss use the longest literal prefix,
                // before truncating keys for reuse by similar masks.
                return terms
                    .iter()
                    .filter_map(|term| term.scan_prefixes(cached_len))
                    .max_by_key(|keys| {
                        let count: Option<usize> = keys.iter().map(|k| cached_len(k)).sum();
                        let length = keys.iter().map(Vec::len).min().unwrap_or(0);
                        (count.map(std::cmp::Reverse), length)
                    });
            }
            Self::Any(terms) => {
                let mut out = Vec::new();
                for term in terms {
                    out.extend(term.scan_prefixes(cached_len)?);
                    if out.len() > 8 {
                        return None;
                    }
                }
                out
            }
            _ => return None,
        };
        keys.sort_unstable();
        keys.dedup();
        (!keys.is_empty() && keys.len() <= 8).then_some(keys)
    }

    // Reorder only candidate intersections. The final field check still
    // evaluates the original tree, preserving phrase order and negations.
    fn seek_priority(&self) -> usize {
        match self {
            Self::Term(Term::Word(word)) => word.literal_prefix_len(),
            Self::Term(Term::Phrase(words)) => words
                .iter()
                .map(Word::literal_prefix_len)
                .max()
                .unwrap_or(0),
            Self::All(items) => items.iter().map(Self::seek_priority).max().unwrap_or(0),
            Self::Any(items) => items.iter().map(Self::seek_priority).min().unwrap_or(0),
            Self::Not(_) | Self::Never => 0,
        }
    }
    pub fn positive_words(self) -> Vec<Word> {
        match self {
            Self::Term(Term::Word(w)) => vec![w],
            Self::Term(Term::Phrase(ws)) => ws,
            Self::All(items) | Self::Any(items) => {
                items.into_iter().flat_map(Self::positive_words).collect()
            }
            Self::Not(_) | Self::Never => Vec::new(),
        }
    }

    pub fn candidates(
        &self,
        restriction: Option<&Ids>,
        lookup: &mut impl FnMut(&Word, Option<&Ids>) -> Result<Ids, String>,
    ) -> Result<Ids, String> {
        match self {
            Self::Term(Term::Word(w)) => lookup(w, restriction),
            Self::Term(Term::Phrase(ws)) => {
                let mut words = ws.iter().collect::<Vec<_>>();
                words.sort_by_key(|w| std::cmp::Reverse(w.literal_prefix_len()));
                intersect(&words, restriction, |w, ids| lookup(w, ids))
            }
            Self::All(items) => {
                let mut ordered = items.iter().collect::<Vec<_>>();
                ordered.sort_by_key(|t| std::cmp::Reverse(t.seek_priority()));
                intersect(&ordered, restriction, |t, ids| t.candidates(ids, lookup))
            }
            Self::Any(items) => {
                let mut ids = Ids::new();
                for item in items {
                    ids.extend(item.candidates(restriction, lookup)?);
                    if ids.len() > crate::ks::sql::MAX_INDEX_CANDIDATES {
                        return Err("context candidate limit (8000000); narrow the search".into());
                    }
                }
                Ok(ids)
            }
            // A phrase candidate set is a superset. Subtracting it would lose
            // documents with a different word order. Check negation on the text.
            Self::Not(_) => restriction.cloned().ok_or_else(|| {
                "context NOT requires a positive condition or attribute restriction".into()
            }),
            Self::Never => Ok(Ids::new()),
        }
    }
}

fn intersect<T>(
    terms: &[T],
    restriction: Option<&Ids>,
    mut search: impl FnMut(&T, Option<&Ids>) -> Result<Ids, String>,
) -> Result<Ids, String> {
    let mut result = None;
    let mut pending = Vec::new();
    for term in terms {
        match search(term, result.as_ref().or(restriction)) {
            Ok(ids) if ids.is_empty() => return Ok(ids),
            Ok(ids) => result = Some(ids),
            Err(e) if e.contains("candidate limit") || e.contains("positive condition") => {
                pending.push(term)
            }
            Err(e) => return Err(e),
        }
    }
    for term in pending {
        result = Some(search(term, result.as_ref().or(restriction))?);
    }
    result
        .or_else(|| restriction.cloned())
        .ok_or_else(|| "CONTAINS syntax (726)".into())
}
