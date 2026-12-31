//! The settings every HTTP client of the launcher starts from. Certificates are checked by the system (Windows' own
//! store; elsewhere the system's trusted roots), so a company's or a security program's HTTPS filtering, whose root is
//! installed there, is trusted as the browser trusts it. ureq alone trusts only the list it is built with.
use ureq::{
    Agent,
    config::ConfigBuilder,
    tls::{RootCerts, TlsConfig},
    typestate::AgentScope,
};

/// A new agent's settings, to add to and build. clippy.toml refuses ureq's own starting points.
#[allow(clippy::disallowed_methods)]
pub(crate) fn config() -> ConfigBuilder<AgentScope> {
    Agent::config_builder().tls_config(
        TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .build(),
    )
}
