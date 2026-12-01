//! Puts the build-time command name into the binary.
//!
//! If the env var `AGENT_SWARM_NAME` is set at build time, the binary uses that
//! value as its default command name. See `src/app_name.rs`.

fn main() {
    println!("cargo:rerun-if-env-changed=AGENT_SWARM_NAME");
    if let Ok(name) = std::env::var("AGENT_SWARM_NAME") {
        let name = name.trim();
        if !name.is_empty() {
            println!("cargo:rustc-env=APP_DEFAULT_NAME={name}");
        }
    }
}
