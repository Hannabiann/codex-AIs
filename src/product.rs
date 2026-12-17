pub const NAME: &str = "codex-AIs";

pub fn runtime_version() -> String {
    format!("{NAME} {} · {} ({} bit)", version(), std::env::consts::ARCH, usize::BITS)
}

/// Cargo needs three version components; the product omits a zero patch.
pub fn version() -> &'static str {
    if env!("CARGO_PKG_VERSION_PATCH") == "0" && env!("CARGO_PKG_VERSION_PRE") == "dev" {
        return concat!(env!("CARGO_PKG_VERSION_MAJOR"), ".", env!("CARGO_PKG_VERSION_MINOR"), "-dev");
    }
    env!("CARGO_PKG_VERSION")
        .strip_suffix(".0")
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}
