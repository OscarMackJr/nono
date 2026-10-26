//! nono - Capability-based sandboxing library
//!
//! This library provides OS-level sandboxing using Landlock (Linux) and
//! Seatbelt (macOS) for capability-based filesystem and network isolation.
//!
//! # Overview
//!
//! nono is a pure sandboxing primitive - it provides the mechanism for
//! OS-enforced isolation without imposing any security policy. Clients
//! (CLI tools, language bindings) define their own policies.
//!
//! # Example
//!
//! ```no_run
//! use nono::{CapabilitySet, AccessMode, Sandbox};
//!
//! fn main() -> nono::Result<()> {
//!     // Build capability set - client must add ALL paths, including system paths
//!     let caps = CapabilitySet::new()
//!         // System paths for executables to run
//!         .allow_path("/usr", AccessMode::Read)?
//!         .allow_path("/lib", AccessMode::Read)?
//!         .allow_path("/bin", AccessMode::Read)?
//!         // User paths
//!         .allow_path("/project", AccessMode::ReadWrite)?
//!         .block_network();
//!
//!     // Check platform support
//!     let support = Sandbox::support_info();
//!     if !support.is_supported {
//!         eprintln!("Warning: {}", support.details);
//!     }
//!
//!     // Apply sandbox - this is irreversible
//!     Sandbox::apply(&caps)?;
//!
//!     // Now running sandboxed...
//!     Ok(())
//! }
//! ```
//!
//! # Platform Support
//!
//! - **Linux**: Uses Landlock LSM (kernel 5.13+)
//! - **macOS**: Uses Seatbelt sandbox
//! - **Other platforms**: Returns `UnsupportedPlatform` error

pub mod agent;
pub mod attestation;
pub mod audit;
pub mod capability;
pub mod diagnostic;
pub mod env_glob;
pub mod error;
pub mod keystore;
pub mod machine_policy;
pub mod manifest;
pub mod manifest_convert;
pub mod net_filter;
pub mod path;
pub mod query;
pub mod receipt;
pub mod receipt_chain;
pub mod sandbox;
pub mod scrub;
pub mod state;
pub mod supervisor;
pub mod trust;
pub mod undo;

// Re-exports for convenience
pub use attestation::{LayerAttestationStatus, ProcessHandle};
pub use capability::{
    AccessMode, CapabilitySet, CapabilitySource, CoveringCapabilities, FsCapability, IpcMode,
    NetworkMode, ProcessInfoMode, SignalMode, SocketScope, UnixSocketCapability, UnixSocketMode,
    UnixSocketOp,
};
pub use diagnostic::{
    dedupe_denials, filesystem_denials_from_violations, follow_up_diagnostics, DenialReason,
    DenialRecord, IpcDenialRecord, NonoDiagnostic, NonoDiagnosticCode, NonoDiagnosticDetail,
    NonoDiagnosticSeverity, NonoRemediation, SandboxViolation, SessionDiagnosticReport,
    SessionObservationInput, StderrObservationKind,
};
pub use error::{NonoError, Result, CGROUP_V2_HINT, WINDOWS_APPCONTAINER_ENV_INCOMPLETE};
pub use keystore::{
    is_apple_password_uri, is_env_uri, is_file_uri, is_keyring_uri, is_op_uri, load_secret_by_ref,
    load_secret_file, load_secrets, redact_apple_password_uri, redact_file_uri, redact_keyring_uri,
    redact_op_uri, store_secret_file, validate_apple_password_uri, validate_destination_env_var,
    validate_env_uri, validate_file_uri, validate_keyring_uri, validate_op_uri, LoadedSecret,
};
pub use machine_policy::{
    read_agent_key_exchange_url, read_machine_egress_policy, validate_agent_key_exchange_url,
    MachineEgressPolicy, TelemetryConfig, TelemetrySeverity,
};
pub use net_filter::{FilterResult, HostFilter};
pub use path::{
    paths_eq, paths_start_with, try_canonicalize, windows_path_syntax_violation,
    WindowsPathViolation,
};
pub use receipt::{
    AgentId, AgentSessionRecord, EnforcementReceipt, EntryPath, KeyId, KeyIdError, LayerId,
    LayerReceiptRow, PurposeId, ServiceId, SessionEndRecord, SessionOutcome, TokenArm,
    AGENT_RECORD_SCHEMA_VERSION, END_RECORD_SCHEMA_VERSION, RECEIPT_SCHEMA_VERSION,
};
pub use receipt_chain::{
    hash_receipt_chain, hash_receipt_event, RECEIPT_CHAIN_DOMAIN, RECEIPT_EVENT_DOMAIN,
};
#[cfg(target_os = "windows")]
pub use sandbox::windows::{
    apply_low_il_label_to_token, create_app_container_profile, create_low_integrity_primary_token,
    deny_sid_on_path, derive_app_container_sid, grant_sid_read_attributes_on_path,
    grant_sid_read_on_path, grant_sid_traverse_on_path, grant_sid_write_on_path,
    known_folder_program_data, label_mask_for_access_mode, low_integrity_label_ace,
    low_integrity_label_and_mask, package_sid_to_string, path_has_write_owner,
    path_is_owned_by_current_user, read_mandatory_label_ace, revoke_sid_on_path,
    try_set_mandatory_label, try_set_mandatory_label_at, AppContainerProfile, MandatoryLevel,
    OwnedAppContainerSid, OwnedHandle,
};
#[cfg(target_os = "windows")]
pub use sandbox::windows::{
    apply_protected_dacl, create_dir_with_protected_dacl, create_file_with_protected_dacl,
    current_user_sid_string, dacl_to_sddl, final_path_of_handle, long_path_name,
    mandatory_label_aces_of_file, open_directory_holding, open_directory_no_follow_read,
    open_file_no_follow, owner_dacl_sddl, owner_dacl_sddl_of_file, walk_ancestors_no_follow,
    MandatoryLabelAce, ProtectedAce, OWNER_RIGHTS_SID, PROTECTED_ACE_FULL_CONTROL,
    PROTECTED_ACE_READ,
};
// AgentRegistry and AgentClassification are available on all platforms
// (classify returns NotAnAgent on non-Windows; insert works everywhere).
pub use agent::{AgentClassification, AgentRegistry};
#[cfg(target_os = "linux")]
pub use sandbox::{
    detect_abi, is_wsl2, landlock_scope_policy, DetectedAbi, LandlockScopePolicy, SeccompOpts,
};
pub use sandbox::{PreviewRuntimeStatus, Sandbox, SupportInfo, SupportStatus};
#[cfg(target_os = "windows")]
pub use sandbox::{
    WindowsFilesystemPolicy, WindowsFilesystemRule, WindowsNetworkBackendKind,
    WindowsNetworkLaunchSupport, WindowsNetworkPolicy, WindowsNetworkPolicyMode,
    WindowsPreviewContext, WindowsPreviewEntryPoint, WindowsSupervisorContext,
    WindowsSupervisorFeatureKind, WindowsSupervisorSupport,
};
pub use scrub::{
    scrub_argv, scrub_argv_with_policy, scrub_header, scrub_header_with_policy, scrub_value,
    scrub_value_with_policy, ScrubPolicy, ScrubPolicyDiff,
};
pub use state::SandboxState;
#[cfg(target_os = "windows")]
pub use supervisor::BrokerTargetProcess;
pub use supervisor::{
    ApprovalBackend, ApprovalDecision, CapabilityRequest, GrantedResourceKind, ResourceGrant,
    ResourceTransferKind, SupervisorSocket, UrlOpenRequest,
};
pub use trust::{
    Enforcement, IncludePatterns, Publisher, SignerIdentity, TrustPolicy, VerificationOutcome,
    VerificationResult,
};
