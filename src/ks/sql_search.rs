//! SQL context operators share argument validation and token locations.
//! Numeric FREETEXT parameters use the host's signed decimal prefix,
//! whereas HYPERLINKED requires a canonical signed integer.
use super::{Issue, Literal, Parser, Predicate, Token};
use crate::db::schema::Schema;
use crate::ks::sql_errors;
use std::ops::Range;

#[derive(Debug, Clone)]
enum Argument {
    Id(u16),
    Name(String, Range<usize>),
}

impl Argument {
    fn from_token(t: &Token) -> Self {
        if t.0 != 'n' {
            return Self::Name(t.1.clone(), t.span());
        }
        let end = t.1.find(['.', 'e', 'E']).unwrap_or(t.1.len());
        let n = t.1[..end].parse::<i32>().unwrap_or_else(|_| {
            if t.1.starts_with('-') {
                i32::MIN
            } else {
                i32::MAX
            }
        });
        Self::Id(n as u16)
    }
}

#[derive(Debug, Clone)]
pub struct FreeTextLinks {
    table: Argument,
    source: Argument,
    target: Argument,
}

impl FreeTextLinks {
    pub(crate) fn resolve(&self, schema: &Schema, statement: &str) -> Result<[u16; 3], String> {
        let table = match &self.table {
            Argument::Id(id) => *id,
            Argument::Name(name, span) => schema
                .areas
                .values()
                .find(|a| a.name == *name)
                .map(|a| a.id)
                .ok_or_else(|| sql_errors::missing_area(statement, span.clone()))?,
        };
        let field = |arg: &Argument| match arg {
            Argument::Id(n) => Ok(*n),
            Argument::Name(name, span) => schema
                .areas
                .get(&table)
                .and_then(|a| a.fields.values().find(|f| f.name == *name))
                .map(|f| f.id)
                .ok_or_else(|| sql_errors::syntax(statement, span.clone(), Issue::Field)),
        };
        Ok([table, field(&self.source)?, field(&self.target)?])
    }
}

pub(crate) enum Search<'a> {
    Contains(&'a str),
    FreeText(&'a str, Option<&'a FreeTextLinks>),
    Hyperlink(u32, Option<&'a str>),
}

impl Parser<'_> {
    fn open_args(&mut self) -> Result<(), String> {
        if !self.sym('(') {
            return Err(self.syntax_at(self.at, Issue::OpenParen));
        }
        Ok(())
    }

    fn end_args(&mut self) -> Result<(), String> {
        if !self.sym(')') {
            return Err(self.syntax_at(self.at, Issue::CloseParen));
        }
        Ok(())
    }

    fn text_argument(&mut self) -> Result<(String, Literal), String> {
        let Some(t) = self.tokens.get(self.at).filter(|t| t.0 == '\'') else {
            return Err(self.syntax_at(self.at, Issue::Argument));
        };
        self.at += 1;
        Ok((t.1.clone(), t.literal(false)))
    }

    pub(super) fn hyperlink(&mut self) -> Result<Predicate, String> {
        self.open_args()?;
        let Some(t) = self.tokens.get(self.at).filter(|t| t.0 == 'n') else {
            return Err(self.syntax_at(self.at, Issue::Argument));
        };
        let oid = t.1.parse::<i32>().ok().filter(|n| n.to_string() == t.1);
        let literal = t.literal(false);
        self.at += 1;
        let label = if self.sym(',') {
            Some(self.text_argument()?.0)
        } else {
            None
        };
        self.end_args()?;
        Ok(match oid {
            Some(n) => Predicate::Hyperlinked(n as u32, label),
            None => Predicate::InvalidOperand {
                operator: "HYPERLINKED",
                fields: vec![],
                literal: Some(literal),
            },
        })
    }

    pub(super) fn contains(&mut self, area: &str) -> Result<Predicate, String> {
        self.open_args()?;
        let field = |p: &mut Self, error_at| {
            if p.sym('*') {
                return Ok(None);
            }
            let Some(token) = p.tokens.get(p.at) else {
                return Err(p.syntax_at(error_at, Issue::MissingField));
            };
            let alias = token.0 == 'w' && token.1 == "KODEKS_NAME";
            if !alias && !token.is_identifier() {
                return Err(p.syntax_at(error_at, Issue::MissingField));
            }
            Ok(Some((p.id()?, alias)))
        };
        let mut column = field(self, self.at - 1)?;
        if let Some((qualifier, _)) = &column {
            if self.sym('.') {
                if !self.matches_area(qualifier, area) {
                    return Err("CONTAINS area mismatch".into());
                }
                column = field(self, self.at)?;
            }
        }
        // K5 resolves the field before reading the next argument. Normal
        // statements are bound in one pass; only check early on a bad tail.
        let separator = self.sym(',');
        if !separator || self.tokens.get(self.at).is_none_or(|t| t.0 != '\'') {
            if let Some((name, false)) = &column {
                self.check_column(area, name)?;
            }
            if !separator {
                return Err(self.syntax_at(self.at, Issue::MissingField));
            }
        }
        let (text, literal) = self.text_argument()?;
        self.end_args()?;
        Ok(match column {
            Some((field, name_alias)) => Predicate::FieldContains {
                field,
                text,
                name_alias,
                literal,
                comparison: false,
            },
            None => Predicate::Contains(text),
        })
    }

    fn link_argument(&mut self, table: bool) -> Result<Argument, String> {
        if !self.sym(',') {
            return Err(self.syntax_at(self.at, Issue::Argument));
        }
        let Some(t) = self
            .tokens
            .get(self.at)
            .filter(|t| t.0 == 'n' || t.is_identifier())
        else {
            return Err(self.syntax_at(self.at, Issue::Argument));
        };
        let argument = Argument::from_token(t);
        if matches!(argument, Argument::Id(u16::MAX)) {
            return Err(if table {
                sql_errors::missing_area(self.source, t.span())
            } else {
                self.syntax_at(self.at, Issue::Field)
            });
        }
        self.at += 1;
        Ok(argument)
    }

    pub(super) fn free_text(&mut self) -> Result<Predicate, String> {
        self.open_args()?;
        let (text, _) = self.text_argument()?;
        let links = if self.tokens.get(self.at).is_some_and(|t| t.0 == ',') {
            Some(Box::new(FreeTextLinks {
                table: self.link_argument(true)?,
                source: self.link_argument(false)?,
                target: self.link_argument(false)?,
            }))
        } else {
            None
        };
        self.end_args()?;
        Ok(Predicate::FreeText(text, links))
    }
}
