//! Finds the command name of the program.
//!
//! The name is configurable, so all code must use `app_name::resolve` and
//! not a hard-coded "agent-swarm".

/// The name when no other source gives a name.
pub const FALLBACK: &str = "agent-swarm";

/// The name from the build (`AGENT_SWARM_NAME` at build time), if set.
pub const BUILD_NAME: Option<&str> = option_env!("APP_DEFAULT_NAME");

/// Returns the command name. The order of the sources is:
/// 1. the `--name` flag,
/// 2. the env var `AGENT_SWARM_NAME`,
/// 3. the build-time name,
/// 4. the file stem of the binary (a renamed binary uses its own name),
/// 5. `FALLBACK`.
pub fn resolve(
    flag: Option<&str>,
    env: Option<&str>,
    build: Option<&str>,
    exe_stem: Option<&str>,
) -> String {
    [flag, env, build, exe_stem]
        .into_iter()
        .flatten()
        .map(sanitize)
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| FALLBACK.to_string())
}

/// Returns the name for the current process.
pub fn from_process(flag: Option<&str>) -> String {
    let env = std::env::var("AGENT_SWARM_NAME").ok();
    let stem = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()));
    resolve(flag, env.as_deref(), BUILD_NAME, stem.as_deref())
}

/// Removes characters that are not safe in file names and env var prefixes.
fn sanitize(name: &str) -> String {
    name.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

/// Finds the value of `--name <x>` or `--name=<x>` before clap parses the args.
/// Clap needs the name to build its help text.
pub fn prescan_flag(args: &[String]) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--name" {
            return it.next().cloned();
        }
        if let Some(v) = a.strip_prefix("--name=") {
            return Some(v.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_has_highest_priority() {
        let n = resolve(Some("crew"), Some("envname"), Some("build"), Some("exe"));
        assert_eq!(n, "crew");
    }

    #[test]
    fn env_before_build_and_exe() {
        assert_eq!(resolve(None, Some("envname"), Some("build"), Some("exe")), "envname");
        assert_eq!(resolve(None, None, Some("build"), Some("exe")), "build");
        assert_eq!(resolve(None, None, None, Some("exe")), "exe");
    }

    #[test]
    fn empty_and_unsafe_values_are_skipped() {
        assert_eq!(resolve(Some("  "), Some("../"), None, None), FALLBACK);
        assert_eq!(resolve(Some("my crew!"), None, None, None), "mycrew");
    }

    #[test]
    fn prescan_finds_both_forms() {
        let a: Vec<String> = ["x", "--name", "crew"].iter().map(|s| s.to_string()).collect();
        assert_eq!(prescan_flag(&a).as_deref(), Some("crew"));
        let b: Vec<String> = ["x", "--name=hive"].iter().map(|s| s.to_string()).collect();
        assert_eq!(prescan_flag(&b).as_deref(), Some("hive"));
    }
}
