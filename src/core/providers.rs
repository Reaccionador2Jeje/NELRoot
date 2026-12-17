//! Provider discovery and capability contracts.
//!
//! Providers describe where work may run. A descriptor never implies that a
//! provider can boot a Linux kernel or run an arbitrary Linux root filesystem.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionKind {
    WasmCoreModule,
    LinuxUserspace,
    LinuxKernel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    /// Can coordinate requests and return metadata.
    pub control_plane: bool,
    /// Can run portable WebAssembly modules without assuming WASI support.
    pub wasm_core_modules: bool,
    /// Can run WASI programs with the syscalls needed by a Linux userspace.
    pub wasi: bool,
    /// Can run ordinary Linux programs against a Linux userspace.
    pub linux_userspace: bool,
    /// Can boot or manage a guest Linux kernel.
    pub linux_kernel: bool,
    /// Provides durable block or filesystem storage to a guest.
    pub persistent_guest_storage: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDescriptor {
    pub id: String,
    pub name: String,
    pub endpoint: String,
    pub capabilities: ProviderCapabilities,
    pub status: ProviderStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStatus {
    Configured,
    Unavailable,
    Experimental,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    InvalidEndpoint(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEndpoint(value) => write!(
                f,
                "provider endpoint must be an absolute HTTPS URL (got {value:?})"
            ),
        }
    }
}

impl std::error::Error for ProviderError {}

/// A provider adapter currently exposes its identity and verified capability
/// contract. Execution methods will be added only when the remote protocol can
/// enforce isolation, quotas, cancellation and authenticated ownership.
pub trait ExecutionProvider {
    fn descriptor(&self) -> ProviderDescriptor;
}

#[derive(Debug, Clone)]
pub struct CloudflareWorkersProvider {
    endpoint: String,
}

impl CloudflareWorkersProvider {
    pub fn new(endpoint: impl Into<String>) -> Result<Self, ProviderError> {
        let endpoint = endpoint.into();
        let valid = endpoint
            .strip_prefix("https://")
            .is_some_and(|host| !host.is_empty() && !host.starts_with('/'));

        if !valid {
            return Err(ProviderError::InvalidEndpoint(endpoint));
        }

        Ok(Self { endpoint })
    }
}

impl ExecutionProvider for CloudflareWorkersProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "cloudflare-workers".to_owned(),
            name: "Cloudflare Workers".to_owned(),
            endpoint: self.endpoint.clone(),
            capabilities: ProviderCapabilities {
                control_plane: true,
                wasm_core_modules: true,
                // Workers' WebAssembly support is not a general WASI/Linux VM.
                wasi: false,
                linux_userspace: false,
                linux_kernel: false,
                persistent_guest_storage: false,
            },
            status: ProviderStatus::Experimental,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloudflare_provider_reports_only_supported_capabilities() {
        let provider = CloudflareWorkersProvider::new("https://nelroot.example.workers.dev")
            .expect("valid HTTPS endpoint");
        let descriptor = provider.descriptor();

        assert_eq!(descriptor.id, "cloudflare-workers");
        assert!(descriptor.capabilities.control_plane);
        assert!(descriptor.capabilities.wasm_core_modules);
        assert!(!descriptor.capabilities.wasi);
        assert!(!descriptor.capabilities.linux_userspace);
        assert!(!descriptor.capabilities.linux_kernel);
        assert!(!descriptor.capabilities.persistent_guest_storage);
    }

    #[test]
    fn provider_rejects_plain_http_and_relative_urls() {
        assert!(CloudflareWorkersProvider::new("http://example.com").is_err());
        assert!(CloudflareWorkersProvider::new("/provider").is_err());
        assert!(CloudflareWorkersProvider::new("https://").is_err());
    }

    #[test]
    fn descriptor_is_serializable() {
        let provider = CloudflareWorkersProvider::new("https://edge.example")
            .expect("valid HTTPS endpoint");
        let json = serde_json::to_value(provider.descriptor()).expect("serialize descriptor");

        assert_eq!(json["id"], "cloudflare-workers");
        assert_eq!(json["capabilities"]["linux_userspace"], false);
    }
}
