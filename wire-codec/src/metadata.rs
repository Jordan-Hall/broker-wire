//! Application identity sent in synchronization tag 127.

/// Identify this client without inventing a terminal signature or host identity.
pub fn environment_metadata(client_build: u32) -> String {
    format!(
        "file=broker-wire\tversion={client_build}\tos_ver={}\t",
        std::env::consts::OS
    )
}
