//! Supervisor IPC for runtime capability expansion
//!
//! This module provides the types, socket helpers, and validation logic for
//! supervisor-child IPC. The supervisor is an unsandboxed parent process that
//! can grant additional capabilities to the sandboxed child at runtime.
//!
//! # Architecture
//!
//! ```text
//! Child (sandboxed) --[supervisor transport]--> Supervisor (unsandboxed) --[ApprovalBackend]--> decision source
//! ```
//!
//! The child sends [`CapabilityRequest`]s over a [`SupervisorSocket`]. The
//! supervisor delegates to an [`ApprovalBackend`] for the decision. If granted,
//! the supervisor opens the path, brokers the opened resource into the child,
//! and returns explicit transfer metadata with the approval response.
//!
//! # Components
//!
//! - **Types** ([`types`]): IPC message types (`CapabilityRequest`, `ApprovalDecision`, `AuditEntry`)
//! - **Socket** ([`socket`]): platform transport with framed messages and brokered resource transfer
//! - **ApprovalBackend** (this module): Trait for pluggable approval decisions
//!
//! # Security
//!
//! - All messages are length-prefixed with a 64 KiB cap to prevent memory exhaustion
//! - Peer authentication via `SO_PEERCRED` (Linux) / `LOCAL_PEERPID` (macOS)
//! - Path comparison uses [`Path::starts_with()`], never string operations

pub mod aipc_sdk;
pub mod policy;
#[cfg(not(target_os = "windows"))]
pub mod socket;
#[cfg(target_os = "windows")]
#[path = "socket_windows.rs"]
pub mod socket;
pub mod types;

pub use aipc_sdk::{
    generate_request_id, request_event, request_job_object, request_mutex, request_pipe,
    request_socket, unsupported_platform_message, RawHandle, RawSocket,
};
pub use socket::SupervisorSocket;
#[cfg(target_os = "windows")]
pub use socket::{
    authenticate_pipe_client, bind_aipc_pipe, broker_event_to_process,
    broker_job_object_to_process, broker_mutex_to_process, broker_pipe_to_process,
    broker_socket_to_process, broker_target_pid, build_capability_pipe_sddl, BrokerTargetProcess,
};
pub use types::{
    ApprovalDecision,
    AuditEntry,
    CapabilityRequest,
    GrantedResourceKind,
    // Phase 18 additions:
    HandleKind,
    HandleTarget,
    PipeDirection,
    ResourceGrant,
    ResourceTransferKind,
    SocketProtocol,
    SocketRole,
    SupervisorMessage,
    SupervisorResponse,
    UrlOpenRequest,
};

use crate::error::Result;

/// Trait for pluggable approval backends.
///
/// Implementors decide whether to grant or deny a [`CapabilityRequest`].
///
/// # Built-in implementations (in nono-cli)
///
/// - `TerminalApproval` — interactive terminal prompt (default)
/// - `WebhookApproval` — POST to external system, block until callback
/// - `PolicyApproval` — auto-approve based on path patterns
///
/// # Implementing in language bindings
///
/// - **Python**: Implement as a protocol class, PyO3 dispatches to Rust
/// - **TypeScript**: Implement as a JS class/callback, napi-rs dispatches to Rust
/// - **C**: Register a callback function pointer via `nono_set_approval_callback()`
///
/// # Example
///
/// ```rust
/// use nono::supervisor::{ApprovalBackend, ApprovalDecision, CapabilityRequest};
/// use nono::Result;
///
/// struct AutoDeny;
///
/// impl ApprovalBackend for AutoDeny {
///     fn request_capability(
///         &self,
///         _request: &CapabilityRequest,
///     ) -> Result<ApprovalDecision> {
///         Ok(ApprovalDecision::Denied {
///             reason: "auto-deny policy".to_string(),
///         })
///     }
///
///     fn backend_name(&self) -> &str {
///         "auto-deny"
///     }
/// }
/// ```
pub trait ApprovalBackend: Send + Sync {
    /// Decide whether to grant or deny a capability request.
    ///
    /// This may block (e.g., waiting for user input or a webhook response).
    /// The supervisor should set a read timeout on the socket to prevent
    /// indefinite blocking.
    ///
    /// # Errors
    ///
    /// Returns an error if the backend encounters a communication failure
    /// or internal error. The supervisor should treat errors as denials.
    fn request_capability(&self, request: &CapabilityRequest) -> Result<ApprovalDecision>;

    /// Human-readable name for this backend (used in audit logs).
    fn backend_name(&self) -> &str;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::AccessMode;

    struct TestDenyBackend;

    impl ApprovalBackend for TestDenyBackend {
        fn request_capability(&self, _request: &CapabilityRequest) -> Result<ApprovalDecision> {
            Ok(ApprovalDecision::Denied {
                reason: "test deny".to_string(),
            })
        }

        fn backend_name(&self) -> &str {
            "test-deny"
        }
    }

    struct TestGrantBackend;

    impl ApprovalBackend for TestGrantBackend {
        fn request_capability(&self, _request: &CapabilityRequest) -> Result<ApprovalDecision> {
            Ok(ApprovalDecision::Approved(
                ResourceGrant::sideband_file_descriptor(_request.access),
            ))
        }

        fn backend_name(&self) -> &str {
            "test-grant"
        }
    }

    #[allow(deprecated)]
    fn make_request() -> CapabilityRequest {
        CapabilityRequest {
            request_id: "test-001".to_string(),
            path: "/tmp/test".into(),
            access: AccessMode::Read,
            reason: Some("unit test".to_string()),
            child_pid: 1234,
            session_id: "sess-001".to_string(),
            session_token: String::new(),
            kind: crate::supervisor::types::HandleKind::File,
            target: None,
            access_mask: 0,
        }
    }

    #[test]
    fn test_capability_request_json_round_trip_preserves_session_token() {
        let mut request = make_request();
        request.session_token = "abcdef0123456789".to_string();
        let json = serde_json::to_string(&request).expect("serialize");
        let decoded: CapabilityRequest = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded.session_token, "abcdef0123456789");
        assert_eq!(decoded.request_id, request.request_id);
    }

    #[test]
    fn test_deny_backend() {
        let backend = TestDenyBackend;
        let request = make_request();
        let decision = backend.request_capability(&request).expect("decision");
        assert!(decision.is_denied());
        assert_eq!(backend.backend_name(), "test-deny");
    }

    #[test]
    fn test_grant_backend() {
        let backend = TestGrantBackend;
        let request = make_request();
        let decision = backend.request_capability(&request).expect("decision");
        assert!(decision.is_approved());
        assert_eq!(backend.backend_name(), "test-grant");
    }

    #[test]
    fn test_approval_decision_methods() {
        let approved =
            ApprovalDecision::Approved(ResourceGrant::sideband_file_descriptor(AccessMode::Read));
        assert!(approved.is_approved());
        assert!(!approved.is_denied());

        let denied = ApprovalDecision::Denied {
            reason: "no".to_string(),
        };
        assert!(!denied.is_approved());
        assert!(denied.is_denied());

        let timeout = ApprovalDecision::Timeout;
        assert!(!timeout.is_approved());
        assert!(!timeout.is_denied());
    }

    #[test]
    fn test_resource_grant_helpers() {
        let unix = ResourceGrant::sideband_file_descriptor(AccessMode::Read);
        assert_eq!(unix.transfer, ResourceTransferKind::SidebandFileDescriptor);
        assert_eq!(unix.resource_kind, GrantedResourceKind::File);
        assert_eq!(unix.raw_handle, None);

        let windows = ResourceGrant::duplicated_windows_file_handle(42, AccessMode::ReadWrite);
        assert_eq!(
            windows.transfer,
            ResourceTransferKind::DuplicatedWindowsHandle
        );
        assert_eq!(windows.resource_kind, GrantedResourceKind::File);
        assert_eq!(windows.raw_handle, Some(42));
    }
}
