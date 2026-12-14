//! Resolve one execution tier for the process before any KS worker starts.
//! The existing KS algorithm policy is independent of the compilation tier.
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    Interpreter,
    Numeric,
    Mixed,
    Loops,
}

pub(super) struct Selection {
    tier: Tier,
    pub(super) overridden: bool,
}

impl Selection {
    fn resolve(saved: bool) -> Self {
        let flag = |name| std::env::var_os(name).map(|value| value == "1");
        let primary = flag("KODEKS_KS_JIT");
        let mixed = flag("KODEKS_JIT_MIXED");
        let loops = flag("KODEKS_JIT_LOOPS");
        let profile = flag("KODEKS_PROFILE") == Some(true);

        // A saved opt-in enables the full stack. An explicit primary flag
        // preserves the individual tiers of the CLI and benchmark interface.
        let full = primary.is_none() && saved;
        let tier = if !cfg!(ks_jit) || profile || !primary.unwrap_or(saved) {
            Tier::Interpreter
        } else if !mixed.unwrap_or(full) {
            Tier::Numeric
        } else if !loops.unwrap_or(full) {
            Tier::Mixed
        } else {
            Tier::Loops
        };
        Self {
            tier,
            overridden: profile || primary.is_some() || mixed.is_some() || loops.is_some(),
        }
    }

    pub(super) fn title(&self) -> &'static str {
        match self.tier {
            Tier::Interpreter => "Интерпретатор",
            Tier::Numeric => "JIT для вычислений и switch",
            Tier::Mixed => "JIT со смешанными участками",
            Tier::Loops => "JIT с обходом документов и строк SQL",
        }
    }
}

static ACTIVE: OnceLock<Selection> = OnceLock::new();

pub(crate) fn initialize(saved: bool) -> std::io::Result<()> {
    let selection = Selection::resolve(saved);
    eprintln!("KS JIT: {}", selection.title());
    ACTIVE
        .set(selection)
        .map_err(|_| std::io::Error::other("KS JIT already initialized"))
}

pub(super) fn current() -> &'static Selection {
    // run-ks and run-ks-code do not load the HTTP server's settings.
    ACTIVE.get_or_init(|| Selection::resolve(false))
}

#[cfg(ks_jit)]
pub(crate) fn jit_enabled() -> bool {
    current().tier >= Tier::Numeric
}

#[cfg(ks_jit)]
pub(crate) fn mixed_jit_enabled() -> bool {
    current().tier >= Tier::Mixed
}

#[cfg(ks_jit)]
pub(crate) fn loop_jit_enabled() -> bool {
    current().tier == Tier::Loops
}
