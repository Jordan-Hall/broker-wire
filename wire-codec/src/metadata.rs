//! Application identity sent in synchronization tag 127.

/// Build the application identity text sent in synchronization tag 127.
///
/// The text is a tab-separated `key=value` list ending in a tab:
/// `file=broker-wire`, `version=<client_build>` and `os_ver=<operating system
/// name>` (from [`std::env::consts::OS`]). It identifies this client without
/// claiming a terminal signature or host identity. `client_build` is the
/// client build number the handshake announced.
pub fn environment_metadata(client_build: u32) -> String {
    format!(
        "file=broker-wire\tversion={client_build}\tos_ver={}\t",
        std::env::consts::OS
    )
}
