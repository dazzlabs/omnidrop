//! Canonical local runtime Control API methods and request/response DTOs
//! (`specs/protocol.md` §2).

use std::fmt;

use dazzdrop_core::{CoreError, ErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Complete catalog of all 41 canonical Control API methods (`specs/protocol.md` §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ControlMethod {
    // 2.1 Identity, Settings & Capabilities (5)
    #[serde(rename = "identity.get")]
    IdentityGet,
    #[serde(rename = "identity.update_display_name")]
    IdentityUpdateDisplayName,
    #[serde(rename = "settings.get")]
    SettingsGet,
    #[serde(rename = "settings.update")]
    SettingsUpdate,
    #[serde(rename = "transport.get_capabilities")]
    TransportGetCapabilities,

    // 2.2 Protocol Adapters (2)
    #[serde(rename = "adapter.list")]
    AdapterList,
    #[serde(rename = "adapter.set_enabled")]
    AdapterSetEnabled,

    // 2.3 Discovery (5)
    #[serde(rename = "discovery.start")]
    DiscoveryStart,
    #[serde(rename = "discovery.stop")]
    DiscoveryStop,
    #[serde(rename = "discovery.refresh")]
    DiscoveryRefresh,
    #[serde(rename = "discovery.list_devices")]
    DiscoveryListDevices,
    #[serde(rename = "discovery.probe_endpoint")]
    DiscoveryProbeEndpoint,

    // 2.4 Trust & Pairing (7)
    #[serde(rename = "pairing.create_invitation")]
    PairingCreateInvitation,
    #[serde(rename = "pairing.join")]
    PairingJoin,
    #[serde(rename = "pairing.confirm")]
    PairingConfirm,
    #[serde(rename = "pairing.reject")]
    PairingReject,
    #[serde(rename = "trust.list")]
    TrustList,
    #[serde(rename = "trust.set_level")]
    TrustSetLevel,
    #[serde(rename = "trust.remove")]
    TrustRemove,

    // 2.5 Transfers (12)
    #[serde(rename = "transfer.create_draft")]
    TransferCreateDraft,
    #[serde(rename = "transfer.update_draft")]
    TransferUpdateDraft,
    #[serde(rename = "transfer.submit_draft")]
    TransferSubmitDraft,
    #[serde(rename = "transfer.create_and_send")]
    TransferCreateAndSend,
    #[serde(rename = "transfer.retry")]
    TransferRetry,
    #[serde(rename = "transfer.accept")]
    TransferAccept,
    #[serde(rename = "transfer.reject")]
    TransferReject,
    #[serde(rename = "transfer.cancel")]
    TransferCancel,
    #[serde(rename = "transfer.get")]
    TransferGet,
    #[serde(rename = "transfer.list")]
    TransferList,
    #[serde(rename = "transfer.delete_history")]
    TransferDeleteHistory,
    #[serde(rename = "transfer.clear_history")]
    TransferClearHistory,

    // 2.6 Web Sessions (5)
    #[serde(rename = "web_session.create")]
    WebSessionCreate,
    #[serde(rename = "web_session.approve_peer")]
    WebSessionApprovePeer,
    #[serde(rename = "web_session.reject_peer")]
    WebSessionRejectPeer,
    #[serde(rename = "web_session.close")]
    WebSessionClose,
    #[serde(rename = "web_session.list")]
    WebSessionList,

    // 2.7 Events (2)
    #[serde(rename = "events.subscribe")]
    EventsSubscribe,
    #[serde(rename = "events.unsubscribe")]
    EventsUnsubscribe,

    // 2.8 Runtime Instance & Client Attachment (4)
    #[serde(rename = "runtime.info")]
    RuntimeInfo,
    #[serde(rename = "runtime.attach")]
    RuntimeAttach,
    #[serde(rename = "runtime.detach")]
    RuntimeDetach,
    #[serde(rename = "runtime.shutdown")]
    RuntimeShutdown,
}

impl ControlMethod {
    /// Complete ordered list of all 42 canonical Control API methods.
    pub const ALL: [Self; 42] = [
        // 2.1 Identity, Settings & Capabilities
        Self::IdentityGet,
        Self::IdentityUpdateDisplayName,
        Self::SettingsGet,
        Self::SettingsUpdate,
        Self::TransportGetCapabilities,
        // 2.2 Protocol Adapters
        Self::AdapterList,
        Self::AdapterSetEnabled,
        // 2.3 Discovery
        Self::DiscoveryStart,
        Self::DiscoveryStop,
        Self::DiscoveryRefresh,
        Self::DiscoveryListDevices,
        Self::DiscoveryProbeEndpoint,
        // 2.4 Trust & Pairing
        Self::PairingCreateInvitation,
        Self::PairingJoin,
        Self::PairingConfirm,
        Self::PairingReject,
        Self::TrustList,
        Self::TrustSetLevel,
        Self::TrustRemove,
        // 2.5 Transfers
        Self::TransferCreateDraft,
        Self::TransferUpdateDraft,
        Self::TransferSubmitDraft,
        Self::TransferCreateAndSend,
        Self::TransferRetry,
        Self::TransferAccept,
        Self::TransferReject,
        Self::TransferCancel,
        Self::TransferGet,
        Self::TransferList,
        Self::TransferDeleteHistory,
        Self::TransferClearHistory,
        // 2.6 Web Sessions
        Self::WebSessionCreate,
        Self::WebSessionApprovePeer,
        Self::WebSessionRejectPeer,
        Self::WebSessionClose,
        Self::WebSessionList,
        // 2.7 Events
        Self::EventsSubscribe,
        Self::EventsUnsubscribe,
        // 2.8 Runtime Instance & Client Attachment
        Self::RuntimeInfo,
        Self::RuntimeAttach,
        Self::RuntimeDetach,
        Self::RuntimeShutdown,
    ];

    /// Returns the exact canonical `<domain>.<action>` method name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IdentityGet => "identity.get",
            Self::IdentityUpdateDisplayName => "identity.update_display_name",
            Self::SettingsGet => "settings.get",
            Self::SettingsUpdate => "settings.update",
            Self::TransportGetCapabilities => "transport.get_capabilities",
            Self::AdapterList => "adapter.list",
            Self::AdapterSetEnabled => "adapter.set_enabled",
            Self::DiscoveryStart => "discovery.start",
            Self::DiscoveryStop => "discovery.stop",
            Self::DiscoveryRefresh => "discovery.refresh",
            Self::DiscoveryListDevices => "discovery.list_devices",
            Self::DiscoveryProbeEndpoint => "discovery.probe_endpoint",
            Self::PairingCreateInvitation => "pairing.create_invitation",
            Self::PairingJoin => "pairing.join",
            Self::PairingConfirm => "pairing.confirm",
            Self::PairingReject => "pairing.reject",
            Self::TrustList => "trust.list",
            Self::TrustSetLevel => "trust.set_level",
            Self::TrustRemove => "trust.remove",
            Self::TransferCreateDraft => "transfer.create_draft",
            Self::TransferUpdateDraft => "transfer.update_draft",
            Self::TransferSubmitDraft => "transfer.submit_draft",
            Self::TransferCreateAndSend => "transfer.create_and_send",
            Self::TransferRetry => "transfer.retry",
            Self::TransferAccept => "transfer.accept",
            Self::TransferReject => "transfer.reject",
            Self::TransferCancel => "transfer.cancel",
            Self::TransferGet => "transfer.get",
            Self::TransferList => "transfer.list",
            Self::TransferDeleteHistory => "transfer.delete_history",
            Self::TransferClearHistory => "transfer.clear_history",
            Self::WebSessionCreate => "web_session.create",
            Self::WebSessionApprovePeer => "web_session.approve_peer",
            Self::WebSessionRejectPeer => "web_session.reject_peer",
            Self::WebSessionClose => "web_session.close",
            Self::WebSessionList => "web_session.list",
            Self::EventsSubscribe => "events.subscribe",
            Self::EventsUnsubscribe => "events.unsubscribe",
            Self::RuntimeInfo => "runtime.info",
            Self::RuntimeAttach => "runtime.attach",
            Self::RuntimeDetach => "runtime.detach",
            Self::RuntimeShutdown => "runtime.shutdown",
        }
    }

    /// Returns whether this control method mutates runtime state and must be
    /// rejected with `RUNTIME_OWNER_SHUTTING_DOWN` during shutdown drain.
    pub const fn is_mutating(self) -> bool {
        !matches!(
            self,
            Self::IdentityGet
                | Self::SettingsGet
                | Self::TransportGetCapabilities
                | Self::AdapterList
                | Self::DiscoveryListDevices
                | Self::TrustList
                | Self::TransferGet
                | Self::TransferList
                | Self::WebSessionList
                | Self::RuntimeInfo
                | Self::RuntimeDetach
                | Self::EventsUnsubscribe
        )
    }
}

impl fmt::Display for ControlMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Request envelope sent from an attached client to the local runtime.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlRequest {
    pub request_id: String,
    pub method: ControlMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl ControlRequest {
    /// Creates a new `ControlRequest`.
    pub fn new(
        request_id: impl Into<String>,
        method: ControlMethod,
        params: Option<Value>,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            method,
            params,
        }
    }
}

/// Unified Control API error body (`{ error_code, message, retryable, details }`)
/// defined in `specs/protocol.md` §2.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlErrorBody {
    pub error_code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl From<CoreError> for ControlErrorBody {
    fn from(err: CoreError) -> Self {
        Self {
            error_code: err.code,
            message: err.message,
            retryable: err.recoverable,
            details: err.details,
        }
    }
}

impl From<&CoreError> for ControlErrorBody {
    fn from(err: &CoreError) -> Self {
        Self {
            error_code: err.code,
            message: err.message.clone(),
            retryable: err.recoverable,
            details: err.details.clone(),
        }
    }
}

impl From<ControlErrorBody> for CoreError {
    fn from(body: ControlErrorBody) -> Self {
        let mut err = CoreError::with_recoverable(body.error_code, body.message, body.retryable);
        if let Some(details) = body.details {
            err = err.with_details(details);
        }
        err
    }
}

/// Response envelope returned by the local runtime for a [`ControlRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlResponse {
    pub request_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ControlErrorBody>,
}

impl ControlResponse {
    /// Constructs a successful response envelope.
    pub fn ok(request_id: impl Into<String>, result: Value) -> Self {
        Self {
            request_id: request_id.into(),
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    /// Constructs a failed response envelope from any error convertible into
    /// [`ControlErrorBody`] (including [`CoreError`]).
    pub fn err(request_id: impl Into<String>, error: impl Into<ControlErrorBody>) -> Self {
        Self {
            request_id: request_id.into(),
            ok: false,
            result: None,
            error: Some(error.into()),
        }
    }
}
