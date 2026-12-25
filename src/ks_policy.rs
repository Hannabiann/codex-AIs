//! Shared policy for algorithmic KS/K-SQL fast paths. Platform support,
//! permissions, transactions and JIT selection are independent of this policy.
//! It is fixed before workers start so compiled functions, shared graphs and
//! caches cannot mix policies.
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
        match self {
            Self::Optimized => "optimized",
            Self::Stock => "stock",
        }
    }
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Optimized => "Ускоренный (по умолчанию)",
            Self::Stock => "Штатные алгоритмы KS",
        }
    }

    #[inline]
    pub(crate) fn allows_fast_paths(self) -> bool {
        matches!(self, Self::Optimized)
    }
}

static ACTIVE: OnceLock<Mode> = OnceLock::new();

pub(crate) fn initialize(mode: Mode) -> std::io::Result<()> {
    ACTIVE
        .set(mode)
        .map_err(|_| std::io::Error::other("KS execution policy already initialized"))
}

/// Returns whether shared interpreter and SQL algorithms may use a fast path.
/// The decision is made once before workers start. JIT remains an independent
/// opt-in because it compiles semantically equivalent bytecode and may be
/// useful with either SQL compatibility mode. Form-specific names must not be
/// checked here: a fast path is enabled by its semantics and data shape, while
/// access checks and write transactions stay on the stock path.
#[inline]
pub(crate) fn fast_paths_enabled() -> bool {
    ACTIVE
        .get()
        .copied()
        .unwrap_or_default()
        .allows_fast_paths()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_text_round_trip() {
        for mode in [Mode::Optimized, Mode::Stock] {
            assert_eq!(Mode::parse(mode.text()).unwrap(), mode);
            assert!(!mode.title().is_empty());
            assert_eq!(mode.allows_fast_paths(), mode == Mode::Optimized);
        }
    }
}
