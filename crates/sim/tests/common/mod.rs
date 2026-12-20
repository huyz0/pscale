//! Shared fixtures: the repository's substrate profiles.

use pscale_sim::Profile;

/// Reads `profiles/<name>.toml` from the repository root.
pub fn profile(name: &str) -> Profile {
    let path = format!("{}/../../profiles/{name}.toml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    Profile::parse(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The conservative profile: Tokyo's inter-AZ pairs are the slowest published.
pub fn tokyo() -> Profile {
    profile("aws-ap-northeast-1")
}
