//! Optional shortcuts over stored KS algorithms. Platform support and ordinary
//! SQL/VM optimizations are independent of this policy. Fixed before workers
//! start so compiled functions, shared graphs and caches cannot mix policies.
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Optimized,
    Stock,
}

impl Mode {
    pub(crate) fn parse(value: &str) -> Result<Self, String> {
        match value {
            "optimized" => Ok(Self::Optimized),
            "stock" => Ok(Self::Stock),
            _ => Err("Исполнение KS: допустимо optimized или stock".into()),
        }
    }
    pub(crate) fn text(self) -> &'static str {
        match self { Self::Optimized => "optimized", Self::Stock => "stock" }
    }
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Optimized => "Ускоренный (по умолчанию)",
            Self::Stock => "Штатные алгоритмы KS",
        }
    }
}

// Every algorithm shortcut must opt in here and be documented in the settings
// help. Do not gate access checks, crash recovery or portable host APIs here.
#[derive(Clone, Copy)]
pub(crate) enum Shortcut {
    EmptyRegistry,
    DeleteTraversal,
    SchemaIteration,
    LazyTopicFilters,
}

static ACTIVE: OnceLock<Mode> = OnceLock::new();

pub(crate) fn initialize(mode: Mode) -> std::io::Result<()> {
    ACTIVE.set(mode).map_err(|_| std::io::Error::other("KS execution policy already initialized"))
}

pub(crate) fn enabled(shortcut: Shortcut) -> bool {
    match shortcut {
        Shortcut::EmptyRegistry | Shortcut::DeleteTraversal | Shortcut::SchemaIteration
        | Shortcut::LazyTopicFilters => {
            ACTIVE.get().copied().unwrap_or_default() == Mode::Optimized
        }
    }
}
