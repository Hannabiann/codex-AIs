//! CONTAINS on a string attribute searches that value, not the document word
//! index. Separators in a case number remain significant within a term.
#[derive(Clone, Debug)]
pub enum Pattern {
    Term(regex::Regex),
    All(Vec<Pattern>),
    Any(Vec<Pattern>),
    Not(Box<Pattern>),
    Never,
}
impl Pattern {
    pub fn matches(&self, text: &str) -> bool {
        match self {
            Self::Term(re) => re.is_match(text),
            Self::All(items) => items.iter().all(|p| p.matches(text)),
            Self::Any(items) => items.iter().any(|p| p.matches(text)),
            Self::Not(item) => !item.matches(text),
            Self::Never => false,
        }
    }
}
fn term(s: &str) -> Result<Pattern, String> {
    if s.contains('!') && (!s.ends_with('!') || s[..s.len() - 1].contains('!')) {
        return Err(format!("CONTAINS syntax (727):{s}"));
    }
    let s = s.strip_suffix('!').unwrap_or(s);
    // The native attribute search drops punctuation around word markers
    // such as "$qq" and "$pe". Keep wildcard positions and punctuation
    // inside the word (case-number separators remain significant).
    let s = if let (Some(first), Some(last)) = (s.find(char::is_alphanumeric), s.rfind(char::is_alphanumeric)) {
        let end = last + s[last..].chars().next().unwrap().len_utf8();
        let prefix = &s[..first];
        let suffix = &s[end..];
        let clean = |margin: &str, separators: &str| {
            if margin.chars().all(|c| c == '*' || separators.contains(c)) {
                margin.chars().filter(|c| *c == '*').collect::<String>()
            } else { margin.to_owned() }
        };
        format!("{}{}{}", clean(prefix, "$#@_+."), &s[first..end], clean(suffix, "$_;:."))
    } else { s.to_owned() };
    let edge = |c: char| c.is_alphanumeric() || c == '*';
    if !s.starts_with(edge) || !s.ends_with(edge) {
        return Ok(Pattern::Never);
    }
    let mask = regex::escape(&s).replace(r"\*", r"[\p{L}\p{N}]*");
    Ok(Pattern::Term(
        regex::RegexBuilder::new(&format!(r"\b{mask}\b"))
            .case_insensitive(true)
            .build()
            .map_err(|e| e.to_string())?,
    ))
}
pub fn parse(text: &str) -> Result<Pattern, String> {
    const ERROR: &str = "CONTAINS syntax (722)";
    if text.len() > 8192 {
        return Err("CONTAINS field query size limit".into());
    }
    #[derive(Clone)]
    enum Token {
        Value(Pattern),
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
                if stop_word(&phrase) { continue; }
                Token::Value(term(&phrase)?)
            }
            c => {
                let mut word = c.to_string();
                while input
                    .peek()
                    .is_some_and(|c| !c.is_whitespace() && !"&|(),\"%".contains(*c))
                {
                    word.push(input.next().unwrap());
                }
                // These are discarded query words, not boolean operators.
                // Only &, | and % alter the expression tree in K5.
                if stop_word(&word) { continue; }
                if word.starts_with('-') && tokens.is_empty() { return Err(ERROR.into()); }
                Token::Value(term(&word)?)
            }
        };
        tokens.push(token);
        if tokens.len() > 256 {
            return Err("CONTAINS field token limit".into());
        }
    }
    fn atom(tokens: &[Token], at: &mut usize, depth: usize) -> Result<Pattern, String> {
        if depth > 24 {
            return Err("CONTAINS field nesting limit".into());
        }
        let token = tokens.get(*at).ok_or("CONTAINS syntax (724)")?.clone();
        *at += 1;
        match token {
            Token::Value(p) => Ok(p),
            Token::Not => Ok(Pattern::Not(Box::new(atom(tokens, at, depth + 1)?))),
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
    fn conjunction(tokens: &[Token], at: &mut usize, depth: usize) -> Result<Pattern, String> {
        let mut values = vec![atom(tokens, at, depth)?];
        loop {
            match tokens.get(*at) {
                Some(Token::And) => *at += 1,
                Some(Token::Value(_) | Token::Open | Token::Not) => {}
                _ => break,
            }
            values.push(atom(tokens, at, depth)?);
        }
        Ok(Pattern::All(values))
    }
    fn expression(tokens: &[Token], at: &mut usize, depth: usize) -> Result<Pattern, String> {
        let mut values = vec![conjunction(tokens, at, depth)?];
        while matches!(tokens.get(*at), Some(Token::Or)) {
            *at += 1;
            values.push(conjunction(tokens, at, depth)?);
        }
        Ok(Pattern::Any(values))
    }
    if text.is_empty() { return Ok(Pattern::Never); }
    if !tokens.iter().any(|t| matches!(t, Token::Value(_))) {
        return Err("CONTAINS syntax (726)".into());
    }
    let mut at = 0;
    let pattern = expression(&tokens, &mut at, 0)?;
    if at != tokens.len() {
        return Err(if tokens[at..].iter().any(|t| matches!(t, Token::Close | Token::Open)) {
            "CONTAINS syntax (721)"
        } else { ERROR }.into());
    }
    Ok(pattern)
}
fn stop_word(s: &str) -> bool {
    matches!(s.to_uppercase().as_str(), "AND" | "OR" | "NOT" | "THE" |
        "И" | "ИЛИ" | "А" | "НЕ" | "В" | "ВО" | "НА" | "С" | "СО" |
        "К" | "О" | "ОБ" | "ОТ" | "ПО" | "ДО" | "ИЗ" | "ЗА" | "ДЛЯ" | "НО")
}
