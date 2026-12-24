//! The string methods use a single-byte extended regular expression language.
//! The separate KS RegExp object has its own syntax. Lower this language to
//! byte expressions. KS ranges compare signed Windows-1251 character codes.
use super::{Fault, Runtime, Value};
use regex_automata::{
    hybrid::dfa::{self, DFA},
    nfa::thompson::{
        pikevm::{Cache, PikeVM},
        WhichCaptures, NFA,
    },
    Anchored, Input, MatchKind, Span,
};
use regex_syntax::hir::{Hir, HirKind};
use std::{borrow::Cow, fmt::Write};

const EMPTY: &str = "empty (sub)expression";
const REPEAT: &str = "repetition-operator operand invalid";
const COUNT: &str = "invalid repetition count(s)";
const BRACKET: &str = "brackets ([ ]) not balanced";
const PAREN: &str = "parentheses not balanced";
const CLASS: &str = "invalid character class";
const COLLATION: &str = "invalid collating element";
const RANGE: &str = "invalid character range";
const SIZE: &str = "out of memory";

fn error(message: &str) -> Fault {
    Fault::api(781, message)
}

fn bytes(s: &str) -> Cow<'_, [u8]> {
    let (bytes, _, lossy) = encoding_rs::WINDOWS_1251.encode(s);
    if !lossy {
        return bytes;
    }
    // The encoder normally emits several ASCII bytes for a nonrepresentable
    // code point. Keep positions stable even in strings supplied by a COM host.
    Cow::Owned(
        s.chars()
            .map(|ch| {
                let mut buf = [0u8; 4];
                let (b, _, bad) = encoding_rs::WINDOWS_1251.encode(ch.encode_utf8(&mut buf));
                if bad {
                    b'?'
                } else {
                    b[0]
                }
            })
            .collect(),
    )
}

fn literal(out: &mut String, ch: u8) {
    let _ = write!(out, "\\x{ch:02X}");
}

// POSIX portable character names. The KS single-byte locale has no
// multi-character collating elements or separate equivalence weights.
fn symbol(name: &[u8]) -> Option<u8> {
    if let [ch] = name {
        return Some(*ch);
    }
    const CONTROLS: [&str; 32] = [
        "NUL", "SOH", "STX", "ETX", "EOT", "ENQ", "ACK", "BEL", "BS", "HT", "LF", "VT", "FF", "CR",
        "SO", "SI", "DLE", "DC1", "DC2", "DC3", "DC4", "NAK", "SYN", "ETB", "CAN", "EM", "SUB",
        "ESC", "IS4", "IS3", "IS2", "IS1",
    ];
    const DIGITS: [&str; 10] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    ];
    let key = std::str::from_utf8(name).ok()?;
    if let Some(i) = CONTROLS.iter().position(|&s| s == key) {
        return Some(i as u8);
    }
    if let Some(i) = DIGITS.iter().position(|&s| s == key) {
        return Some(b'0' + i as u8);
    }
    Some(match key {
        "alert" => 7,
        "backspace" => 8,
        "tab" => b'\t',
        "newline" => b'\n',
        "vertical-tab" => 11,
        "form-feed" => 12,
        "carriage-return" => b'\r',
        "FS" => 28,
        "GS" => 29,
        "RS" => 30,
        "US" => 31,
        "DEL" => 127,
        "space" => b' ',
        "exclamation-mark" => b'!',
        "quotation-mark" => b'"',
        "number-sign" => b'#',
        "dollar-sign" => b'$',
        "percent-sign" => b'%',
        "ampersand" => b'&',
        "apostrophe" => b'\'',
        "left-parenthesis" => b'(',
        "right-parenthesis" => b')',
        "asterisk" => b'*',
        "plus-sign" => b'+',
        "comma" => b',',
        "hyphen" | "hyphen-minus" => b'-',
        "full-stop" | "period" => b'.',
        "slash" | "solidus" => b'/',
        "colon" => b':',
        "semicolon" => b';',
        "less-than-sign" => b'<',
        "equals-sign" => b'=',
        "greater-than-sign" => b'>',
        "question-mark" => b'?',
        "commercial-at" => b'@',
        "left-square-bracket" => b'[',
        "backslash" | "reverse-solidus" => b'\\',
        "right-square-bracket" => b']',
        "circumflex" | "circumflex-accent" => b'^',
        "underscore" | "low-line" => b'_',
        "grave-accent" => b'`',
        "left-brace" | "left-curly-bracket" => b'{',
        "vertical-line" => b'|',
        "right-brace" | "right-curly-bracket" => b'}',
        "tilde" => b'~',
        _ => return None,
    })
}

fn byte_range(out: &mut String, lo: u8, hi: u8) -> Result<(), Fault> {
    if (lo as i8) > (hi as i8) {
        return Err(error(RANGE));
    }
    // A valid range can cross from a negative stored byte to a positive
    // one. The byte matcher consumes unsigned ranges, so split at zero.
    literal(out, lo);
    if lo > hi {
        out.push_str(r"-\xFF\x00");
    }
    out.push('-');
    literal(out, hi);
    Ok(())
}

struct Parser<'a> {
    src: &'a [u8],
    parents: Vec<usize>,
    alternatives: bool,
}

impl Parser<'_> {
    fn take(&mut self) -> Option<u8> {
        let (&ch, tail) = self.src.split_first()?;
        self.src = tail;
        Some(ch)
    }

    fn eat(&mut self, ch: u8) -> bool {
        if self.src.first() != Some(&ch) {
            return false;
        }
        self.src = &self.src[1..];
        true
    }

    fn collating(&mut self, marker: u8) -> Result<u8, Fault> {
        let start = &self.src[2..];
        let end = start
            .windows(2)
            .position(|s| s == [marker, b']'])
            .ok_or_else(|| error(BRACKET))?;
        let ch = symbol(&start[..end]).ok_or_else(|| error(COLLATION))?;
        self.src = &start[end + 2..];
        Ok(ch)
    }

    fn element(&mut self) -> Result<u8, Fault> {
        if self.src.starts_with(b"[.") {
            self.collating(b'.')
        } else {
            self.take().ok_or_else(|| error(BRACKET))
        }
    }

    fn bracket(&mut self, out: &mut String) -> Result<(), Fault> {
        for (token, anchor) in [(b"[:<:]]", r"\b{start}"), (b"[:>:]]", r"\b{end}")] {
            if let Some(rest) = self.src.strip_prefix(token) {
                self.src = rest;
                out.push_str(anchor);
                return Ok(());
            }
        }
        out.push('[');
        if self.eat(b'^') {
            out.push('^');
        }
        let mut first = true;
        loop {
            if !first && self.eat(b']') {
                break;
            }
            if self.src.starts_with(b"[:") {
                let end = self
                    .src
                    .windows(2)
                    .position(|s| s == b":]")
                    .ok_or_else(|| error(CLASS))?;
                let name = self.src.get(2..end).ok_or_else(|| error(CLASS))?;
                if !matches!(
                    name,
                    b"alnum"
                        | b"alpha"
                        | b"blank"
                        | b"cntrl"
                        | b"digit"
                        | b"graph"
                        | b"lower"
                        | b"print"
                        | b"punct"
                        | b"space"
                        | b"upper"
                        | b"xdigit"
                ) {
                    return Err(error(CLASS));
                }
                out.push_str(std::str::from_utf8(&self.src[..end + 2]).map_err(|_| error(CLASS))?);
                self.src = &self.src[end + 2..];
            } else if self.src.starts_with(b"[=") {
                literal(out, self.collating(b'=')?);
            } else if self.src.starts_with(b"-]") || first && self.src.starts_with(b"-") {
                self.take();
                literal(out, b'-');
            } else {
                if self.src.starts_with(b"-") {
                    return Err(error(RANGE));
                }
                let lo = self.element()?;
                if !self.src.starts_with(b"-]") && self.eat(b'-') {
                    byte_range(out, lo, self.element()?)?;
                } else {
                    literal(out, lo);
                }
            }
            first = false;
        }
        out.push(']');
        Ok(())
    }

    fn number(&mut self) -> Result<usize, Fault> {
        let mut n = 0;
        while let Some(ch @ b'0'..=b'9') = self.src.first().copied() {
            n = n * 10 + (ch - b'0') as usize;
            if n > 255 {
                return Err(error(COUNT));
            }
            self.src = &self.src[1..];
        }
        Ok(n)
    }

    fn quantifier(&self) -> bool {
        matches!(self.src, [b'+' | b'?' | b'*', ..] | [b'{', b'0'..=b'9', ..])
    }

    fn repeat(&mut self, out: &mut String, start: usize) -> Result<(), Fault> {
        match self.take() {
            Some(b'{') => {
                let lo = self.number()?;
                let hi = if !self.eat(b',') {
                    Some(lo)
                } else if self.src.first().is_some_and(u8::is_ascii_digit) {
                    Some(self.number()?)
                } else {
                    None
                };
                if !self.eat(b'}') {
                    return Err(error(if self.src.contains(&b'}') {
                        COUNT
                    } else {
                        "braces not balanced"
                    }));
                }
                match hi {
                    Some(v) if v < lo => return Err(error(COUNT)),
                    Some(0) => out.truncate(start),
                    Some(v) => {
                        let _ = write!(out, "{{{lo},{v}}}");
                    }
                    None => {
                        let _ = write!(out, "{{{lo},}}");
                    }
                }
                Ok(())
            }
            Some(ch) => {
                out.push(char::from(ch));
                Ok(())
            }
            None => Err(error(REPEAT)),
        }
    }

    // Group numbers follow opening parentheses in the source. Named groups
    // keep that order when an earlier expression is eliminated by {0}.
    fn expression(&mut self, parent: usize, depth: usize) -> Result<String, Fault> {
        if depth > 96 {
            return Err(error(SIZE));
        }
        let mut out = String::new();
        loop {
            let branch = out.len();
            while !matches!(self.src.first(), None | Some(b')' | b'|')) {
                if self.quantifier() {
                    return Err(error(REPEAT));
                }
                let start = out.len();
                let ch = self.take().ok_or_else(|| error(EMPTY))?;
                match ch {
                    b'(' => {
                        let group = self.parents.len() + 1;
                        self.parents.push(parent);
                        let _ = write!(out, "(?P<g{group}>");
                        if self.src.first() != Some(&b')') {
                            if self.src.is_empty() {
                                return Err(error(PAREN));
                            }
                            out.push_str(&self.expression(group, depth + 1)?);
                        }
                        if !self.eat(b')') {
                            return Err(error(PAREN));
                        }
                        out.push(')');
                    }
                    b'[' => self.bracket(&mut out)?,
                    b'\\' => literal(
                        &mut out,
                        self.take()
                            .ok_or_else(|| error(r"trailing backslash (\)"))?,
                    ),
                    b'^' | b'$' | b'.' => out.push(char::from(ch)),
                    _ => literal(&mut out, ch),
                }
                if self.quantifier() {
                    if ch == b'^' {
                        return Err(error(REPEAT));
                    }
                    self.repeat(&mut out, start)?;
                }
            }
            if out.len() == branch {
                return Err(error(if parent == 0 && self.src.starts_with(b")") {
                    PAREN
                } else {
                    EMPTY
                }));
            }
            if !self.eat(b'|') {
                return Ok(out);
            }
            self.alternatives = true;
            out.push('|');
        }
    }
}

fn complex_repeat(hir: &Hir) -> bool {
    if hir.properties().explicit_captures_len() == 0 {
        return false;
    }
    if let HirKind::Repetition(rep) = hir.kind() {
        if rep.min > 1
            || rep.max.is_some_and(|n| n > 1)
            || rep.sub.properties().minimum_len() == Some(0)
        {
            return true;
        }
    }
    hir.kind().subs().iter().any(complex_repeat)
}

fn matcher(hir: &Hir, kind: MatchKind, groups: bool) -> Result<PikeVM, Fault> {
    let config = NFA::config()
        .utf8(false)
        .which_captures(if groups {
            WhichCaptures::All
        } else {
            WhichCaptures::Implicit
        })
        .nfa_size_limit(Some(1024 * 1024));
    let nfa = NFA::compiler()
        .configure(config)
        .build_from_hir(hir)
        .map_err(|_| error(SIZE))?;
    PikeVM::builder()
        .configure(PikeVM::config().match_kind(kind))
        .build_from_nfa(nfa)
        .map_err(|_| error(SIZE))
}

// Finding the leftmost longest whole match does not fix subexpressions.
// At each split, the first part takes the longest span for which the
// remainder still matches in full. Equal-length branches use source order.
// This pass is only needed by match() for alternatives or counted subexpressions.
struct Dissect<'a> {
    data: &'a [u8],
    spans: &'a mut [Span],
    work: usize,
}
struct AnchoredMatch {
    vm: PikeVM,
    cache: Cache,
}

impl AnchoredMatch {
    fn new(hir: &Hir) -> Result<Self, Fault> {
        let vm = matcher(hir, MatchKind::All, false)?;
        let cache = vm.create_cache();
        Ok(Self { vm, cache })
    }

    fn end(&mut self, data: &[u8], from: usize, to: usize) -> Option<usize> {
        self.vm
            .find(
                &mut self.cache,
                Input::new(data).span(from..to).anchored(Anchored::Yes),
            )
            .map(|m| m.end())
    }
}

impl Dissect<'_> {
    fn charge(&mut self, size: usize) -> Result<(), Fault> {
        self.work = self.work.saturating_add(size);
        // Serial dissection can try several endpoints even though the
        // main automaton is linear. Bound rescanning of ambiguous input.
        if self.work > 64 * 1024 * 1024 {
            return Err(error(SIZE));
        }
        crate::execution::check()?;
        Ok(())
    }

    fn split(&mut self, item: &Hir, rest: &[Hir], span: Span) -> Result<usize, Fault> {
        if rest.is_empty() {
            return Ok(span.end);
        }
        let props = item.properties();
        let min = props.minimum_len().ok_or_else(|| error(SIZE))?;
        if props.maximum_len() == Some(min) {
            return Ok((span.start + min).min(span.end));
        }
        self.charge(rest.len())?;
        let tail = Hir::concat(rest.to_vec());
        let tail_min = tail.properties().minimum_len().ok_or_else(|| error(SIZE))?;
        if tail.properties().maximum_len() == Some(tail_min) {
            return Ok(span.end.saturating_sub(tail_min).max(span.start));
        }
        let mut lhs = AnchoredMatch::new(item)?;
        let mut rhs = AnchoredMatch::new(&tail)?;
        let mut limit = span.end.saturating_sub(tail_min);
        while limit >= span.start + min {
            self.charge(1 + span.len())?;
            let Some(end) = lhs.end(self.data, span.start, limit) else {
                break;
            };
            if rhs.end(self.data, end, span.end) == Some(span.end) {
                return Ok(end);
            }
            if end == span.start {
                break;
            }
            limit = end - 1;
        }
        Err(error(SIZE))
    }

    fn repeat(&mut self, rep: &regex_syntax::hir::Repetition, mut span: Span) -> Result<(), Fault> {
        let mut min = rep.min.max(1);
        let mut max = rep.max;
        if span.is_empty()
            && rep.min == 0
            && AnchoredMatch::new(&rep.sub)?
                .end(self.data, span.start, span.end)
                .is_none()
        {
            return Ok(());
        }
        // Counted copies preceding the final occurrence keep their own
        // captures. Optional copies precede the last required one, so a
        // longer earlier occurrence may have to yield some of its input.
        while min > 1 || max.is_some_and(|n| n > 1) {
            self.charge(1 + rep.sub.properties().explicit_captures_len())?;
            let optional = min == 1;
            if !optional {
                min -= 1;
            }
            max = max.map(|n| n - 1);
            let tail = Hir::repetition(regex_syntax::hir::Repetition {
                min,
                max,
                greedy: true,
                sub: rep.sub.clone(),
            });
            let head = if optional {
                Hir::repetition(regex_syntax::hir::Repetition {
                    min: 0,
                    max: Some(1),
                    greedy: true,
                    sub: rep.sub.clone(),
                })
            } else {
                (*rep.sub).clone()
            };
            let end = self.split(&head, &[tail], span)?;
            self.capture(&head, (span.start..end).into())?;
            span.start = end;
        }
        if max == Some(1) {
            return self.capture(&rep.sub, span);
        }
        // For an unbounded run only the last successful iteration is
        // dissected. An empty final match is valid and stops the loop.
        let mut inner = AnchoredMatch::new(&rep.sub)?;
        let mut at = span.start;
        let mut last = None;
        while let Some(next) = inner.end(self.data, at, span.end) {
            self.charge(1 + next - at)?;
            last = Some((at..next).into());
            if next == at {
                break;
            }
            at = next;
        }
        if let Some(last) = last {
            self.capture(&rep.sub, last)?;
        }
        Ok(())
    }

    fn capture(&mut self, hir: &Hir, span: Span) -> Result<(), Fault> {
        if hir.properties().explicit_captures_len() == 0 {
            return Ok(());
        }
        match hir.kind() {
            HirKind::Capture(group) => {
                let slot = group
                    .name
                    .as_deref()
                    .and_then(|s| s.strip_prefix('g'))
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or_else(|| error(SIZE))?;
                *self.spans.get_mut(slot).ok_or_else(|| error(SIZE))? = span;
                self.capture(&group.sub, span)?;
            }
            HirKind::Alternation(options) => {
                for branch in options {
                    self.charge(1 + span.len())?;
                    if AnchoredMatch::new(branch)?.end(self.data, span.start, span.end)
                        == Some(span.end)
                    {
                        return self.capture(branch, span);
                    }
                }
                return Err(error(SIZE));
            }
            HirKind::Concat(parts) => {
                let mut start = span.start;
                for (i, part) in parts.iter().enumerate() {
                    let end = self.split(part, &parts[i + 1..], (start..span.end).into())?;
                    self.capture(part, (start..end).into())?;
                    start = end;
                }
            }
            HirKind::Repetition(repeat) => self.repeat(repeat, span)?,
            _ => (),
        }
        Ok(())
    }
}
// Keep a few small compiled expressions per KS request. Scratch buffers
// and captured text are never shared across sessions or executors.
#[derive(Default)]
pub(super) struct Patterns(Vec<(String, Box<Pattern>)>);

struct Reverse {
    dfa: DFA,
    cache: dfa::Cache,
}

impl Reverse {
    fn new(hir: &Hir) -> Option<Self> {
        let nfa = NFA::compiler()
            .configure(
                NFA::config()
                    .reverse(true)
                    .utf8(false)
                    .which_captures(WhichCaptures::None)
                    .nfa_size_limit(Some(256 * 1024)),
            )
            .build_from_hir(hir)
            .ok()?;
        let dfa = DFA::builder()
            .configure(DFA::config().cache_capacity(128 * 1024))
            .build_from_nfa(nfa)
            .ok()?;
        let cache = dfa.create_cache();
        Some(Self { dfa, cache })
    }
}

pub(super) struct Pattern {
    first: PikeVM,
    longest: Option<PikeVM>,
    hir: Hir,
    dissect: bool,
    reverse: Option<Reverse>,
    cache: Cache,
    parents: Vec<usize>,
}

impl Pattern {
    pub(super) fn new(pattern: &str) -> Result<Self, Fault> {
        if pattern.len() > 16384 {
            return Err("regex pattern limit".into());
        }
        let input = bytes(pattern);
        let mut parser = Parser {
            src: &input,
            parents: vec![],
            alternatives: false,
        };
        let expr = parser.expression(0, 0)?;
        if !parser.src.is_empty() {
            return Err(error(PAREN));
        }
        let pattern = regex_syntax::ParserBuilder::new()
            .unicode(false)
            .utf8(false)
            .dot_matches_new_line(true)
            .build()
            .parse(&expr)
            .map_err(|_| error(SIZE))?;
        let dissect =
            !parser.parents.is_empty() && (parser.alternatives || complex_repeat(&pattern));
        let first = matcher(&pattern, MatchKind::LeftmostFirst, !dissect)?;
        let nfa = first.get_nfa();
        // PikeVM stores two slot tables. Bound their product as well as
        // the compiled expression, before allocating any scratch space.
        if nfa
            .states()
            .len()
            .saturating_mul(nfa.group_info().slot_len())
            > 2 * 1024 * 1024
        {
            return Err(error(SIZE));
        }
        // An unanchored all-matches search would end at the LAST match.
        // Find the leftmost start first, then keep alternatives alive only
        // from that start. Both VMs share the NFA and the scratch area.
        let longest = if parser.alternatives || dissect {
            Some(
                PikeVM::builder()
                    .configure(PikeVM::config().match_kind(MatchKind::All))
                    .build_from_nfa(nfa.clone())
                    .map_err(|_| error(SIZE))?,
            )
        } else {
            None
        };
        let cache = first.create_cache();
        Ok(Self {
            first,
            longest,
            hir: pattern,
            dissect,
            reverse: None,
            cache,
            parents: parser.parents,
        })
    }

    fn cacheable(&self) -> bool {
        // The reverse automaton is optional, with its own small memory cap.
        let nfa = self.first.get_nfa();
        nfa.memory_usage().saturating_add(self.cache.memory_usage()) <= 128 * 1024
    }

    // With a full bound and no assertion on the left context, every match
    // start is also a valid suffix start. Stop the reverse automaton at its
    // first success. An empty match at the end would not be a KS position.
    fn last_start(&mut self, data: &[u8]) -> Option<i64> {
        let props = self.hir.properties();
        if data.len() < 256
            || props.minimum_len().unwrap_or(0) == 0
            || !props
                .look_set()
                .remove(regex_syntax::hir::Look::End)
                .is_empty()
        {
            return None;
        }
        if self.reverse.is_none() {
            self.reverse = Reverse::new(&self.hir);
        }
        let rev = self.reverse.as_mut()?;
        let input = Input::new(data).earliest(true);
        let found = rev.dfa.try_search_rev(&mut rev.cache, &input).ok()?;
        Some(found.map_or(-1, |m| m.offset() as i64))
    }

    fn span(&mut self, data: &[u8]) -> Option<Span> {
        let found = self.first.find(&mut self.cache, data)?;
        let Some(all) = &self.longest else {
            return Some(found.span());
        };
        let from = Input::new(data)
            .span(found.start()..data.len())
            .anchored(Anchored::Yes);
        all.find(&mut self.cache, from).map(|m| m.span())
    }

    pub(super) fn groups(&mut self, text: &str) -> Result<Option<Vec<Span>>, Fault> {
        let data = bytes(text);
        let mut spans = vec![Span::from(0..0); self.parents.len() + 1];
        if self.dissect {
            let Some(found) = self.first.find(&mut self.cache, &data[..]) else {
                return Ok(None);
            };
            let input = Input::new(&data)
                .span(found.start()..data.len())
                .anchored(Anchored::Yes);
            let Some(m) = self
                .longest
                .as_ref()
                .and_then(|vm| vm.find(&mut self.cache, input))
            else {
                return Ok(None);
            };
            Dissect {
                data: &data,
                spans: &mut spans,
                work: 0,
            }
            .capture(&self.hir, m.span())?;
        } else {
            let mut captures = self.first.create_captures();
            self.first
                .captures(&mut self.cache, data.as_ref(), &mut captures);
            let Some(found) = captures.get_match() else {
                return Ok(None);
            };
            spans[0] = found.span();
            for (index, &parent) in self.parents.iter().enumerate() {
                let outer = spans[parent];
                // A child absent from the last repetition must not inherit a
                // value from an earlier repetition of the surrounding group.
                if let Some(slot) = captures
                    .get_group_by_name(&format!("g{}", index + 1))
                    .filter(|s| s.start >= outer.start && s.end <= outer.end)
                {
                    spans[index + 1] = slot;
                }
            }
        }
        spans.remove(0);
        if !text.is_ascii() && !spans.is_empty() {
            // Map only the requested offsets, without a per-character index.
            let mut ends: Vec<_> = spans
                .iter_mut()
                .flat_map(|s| [&mut s.start, &mut s.end])
                .collect();
            ends.sort_unstable_by_key(|n| **n);
            let mut positions = text.char_indices().enumerate().peekable();
            for end in ends {
                while positions.peek().is_some_and(|(n, _)| *n < *end) {
                    positions.next();
                }
                *end = positions.peek().map_or(text.len(), |(_, (n, _))| *n);
            }
        }
        Ok(Some(spans))
    }

    pub(super) fn split(
        &mut self,
        text: &str,
        mut add: impl FnMut(&str) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        let data = bytes(text);
        let mut at = 0;
        let mut remaining = text;
        while at < data.len() {
            let Some(span) = self.span(&data[at..]) else {
                add(remaining)?;
                break;
            };
            if span.end == 0 {
                return Err(error("separator matches an empty string"));
            }
            let mut chars = remaining.chars();
            if span.start != 0 {
                chars.nth(span.start - 1);
            }
            add(&remaining[..remaining.len() - chars.as_str().len()])?;
            if span.end > span.start {
                chars.nth(span.end - span.start - 1);
            }
            remaining = chars.as_str();
            at += span.end;
        }
        Ok(())
    }
}

impl Runtime<'_> {
    pub(super) fn with_string_pattern<T>(
        &mut self,
        pattern: &str,
        f: impl FnOnce(&mut Self, &mut Pattern) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        let cache = &mut self.string_patterns.0;
        let mut entry = match cache.iter().rposition(|(key, _)| key == pattern) {
            Some(pos) => cache.remove(pos),
            None => {
                let mut re = Pattern::new(pattern)?;
                if pattern.len() > 1024 || !re.cacheable() {
                    return f(self, &mut re);
                }
                (pattern.to_owned(), Box::new(re))
            }
        };
        let result = f(self, &mut entry.1);
        if !entry.1.cacheable() {
            return result;
        }
        let cache = &mut self.string_patterns.0;
        if cache.len() >= 4 {
            cache.remove(0);
        }
        cache.push(entry);
        result
    }

    pub(super) fn pattern_index(
        &mut self,
        text: &str,
        pattern: &str,
        position: usize,
        reverse: bool,
    ) -> Result<Value, Fault> {
        self.with_string_pattern(pattern, |rt, re| {
            let data = bytes(text);
            if !reverse {
                let m = re.first.find(&mut re.cache, &data[position..]);
                return Ok(Value::integer(m.map_or(-1, |m| m.start() as i64)));
            }
            if position == data.len() {
                if let Some(at) = re.last_start(&data) {
                    return Ok(Value::integer(at));
                }
            }
            // KS tests the bound against the match within EACH remaining
            // suffix. Advance by one character to allow overlapping matches.
            let mut result = -1;
            let mut at = 0;
            while at < data.len() && position != 0 {
                rt.tick()?;
                let suffix = &data[at..];
                let input = Input::new(suffix).anchored(Anchored::Yes);
                let start = if re.first.is_match(&mut re.cache, input) {
                    0
                } else if let Some(m) = re.first.find(&mut re.cache, suffix) {
                    m.start()
                } else {
                    break;
                };
                if start >= position {
                    break;
                }
                result = (at + start) as i64;
                at += start + 1;
            }
            Ok(Value::integer(result))
        })
    }
}
