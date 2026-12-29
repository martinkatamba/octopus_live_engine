//! The environment variables the core reads (`OCTOPUS_JWT_SECRET`,
//! `OCTOPUS_API_KEYS`, a webhook's `secret_env`, `SQLITE_PATH`, ...), with
//! values a host may set in code over the process's own (the .NET
//! tutorial's D13). On Linux and macOS a .NET app's
//! `Environment.SetEnvironmentVariable` changes only .NET's copy, which
//! native code never sees; a host hands such values to [`set_var`]. They are
//! the process's, as environment variables are.

use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

fn overrides() -> &'static RwLock<BTreeMap<String, String>> {
    static OVERRIDES: OnceLock<RwLock<BTreeMap<String, String>>> = OnceLock::new();
    OVERRIDES.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// The variable's value: the one set with [`set_var`], else the process's.
pub fn var(name: &str) -> Option<String> {
    if let Some(v) = overrides()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(name)
    {
        return Some(v.clone());
    }
    std::env::var(name).ok()
}

/// Sets a value the core reads as the variable `name`, over the process's;
/// `None` forgets it, so the process's applies again.
pub fn set_var(name: &str, value: Option<&str>) {
    let mut map = overrides().write().unwrap_or_else(|e| e.into_inner());
    match value {
        Some(v) => {
            map.insert(name.to_string(), v.to_string());
        }
        None => {
            map.remove(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_set_in_code_wins_over_the_processs_until_forgotten() {
        let name = "OCTOPUS_TEST_ENV_OVERRIDE_D13";
        assert_eq!(var(name), None);
        set_var(name, Some("from-code"));
        assert_eq!(var(name).as_deref(), Some("from-code"));
        set_var(name, None);
        assert_eq!(var(name), None);
    }
}
