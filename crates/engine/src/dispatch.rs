//! Full 41-method Control API dispatcher for [`EngineCore`]
//! (`specs/protocol.md` §2 & §3).

use std::collections::HashSet;
use std::path::{Component, Path};
use std::sync::Arc;

use dazzdrop_core::{
    sanitize_relative_path, validate_adapter_config_update, AutoAcceptPolicy, ChannelCapabilities,
    ChannelKind, ClientKind, ConflictPolicy, CoreError, CoreResult, DeviceKind, ErrorCode,
    ItemKind, ProtocolAdapterCapabilities, ProtocolKind, RuntimeOwnerKind, TimestampMs, Transfer,
    TransferDirection, TransferItem, TransferState, TrustLevel, TrustRecord, WebSessionMode,
};
use dazzdrop_protocol::{
    compute_key_fingerprint, decode_public_key_b64, ControlMethod, ControlRequest, ControlResponse,
    EventKind,
};
use dazzdrop_storage::{CredentialStore, StagingPaths, StateStore};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::current_timestamp_ms;
use crate::hosted::{
    cleanup_transfer_staging_dirs, pin_secret_key, public_identity_json,
    transfer_state_changed_payload, EngineCore, EngineMutableState, TransferOwnership,
};
use crate::{airdrop_flow, lan_flow, localsend_flow, quick_share_flow, web_flow};

const MAX_DISPLAY_NAME_LEN: usize = 64;

impl EngineCore {
    /// Dispatches any of the 41 canonical Control API methods for
    /// `client_session_id` and returns a structured [`ControlResponse`].
    pub(crate) async fn dispatch(
        self: &Arc<Self>,
        client_session_id: &str,
        request: ControlRequest,
    ) -> ControlResponse {
        let request_id = request.request_id.clone();

        // Reject all mutating Control API methods and new `runtime.attach` calls
        // once shutdown drain has started (`specs/protocol.md` §2).
        if self.is_shutting_down() && request.method.is_mutating() {
            return ControlResponse::err(
                request_id,
                CoreError::new(
                    ErrorCode::RuntimeOwnerShuttingDown,
                    "runtime owner is shutting down",
                ),
            );
        }

        let outcome: CoreResult<Value> = match request.method {
            // 2.1 Identity, Settings & Capabilities
            ControlMethod::IdentityGet => self.handle_identity_get().await,
            ControlMethod::IdentityUpdateDisplayName => {
                self.handle_identity_update_display_name(request.params)
                    .await
            }
            ControlMethod::SettingsGet => self.handle_settings_get().await,
            ControlMethod::SettingsUpdate => self.handle_settings_update(request.params).await,
            ControlMethod::TransportGetCapabilities => self.handle_transport_get_capabilities(),

            // 2.2 Protocol Adapters
            ControlMethod::AdapterList => self.handle_adapter_list().await,
            ControlMethod::AdapterSetEnabled => {
                self.handle_adapter_set_enabled(request.params).await
            }

            // 2.3 Discovery
            ControlMethod::DiscoveryStart => self.handle_discovery_start().await,
            ControlMethod::DiscoveryStop => self.handle_discovery_stop().await,
            ControlMethod::DiscoveryRefresh => self.handle_discovery_refresh().await,
            ControlMethod::DiscoveryListDevices => {
                self.handle_discovery_list_devices(request.params).await
            }
            ControlMethod::DiscoveryProbeEndpoint => {
                self.handle_discovery_probe_endpoint(request.params).await
            }

            // 2.4 Trust & Pairing
            ControlMethod::PairingCreateInvitation => {
                self.handle_pairing_create_invitation(request.params).await
            }
            ControlMethod::PairingJoin => self.handle_pairing_join(request.params).await,
            ControlMethod::PairingConfirm => self.handle_pairing_confirm(request.params).await,
            ControlMethod::PairingReject => self.handle_pairing_reject(request.params).await,
            ControlMethod::TrustList => self.handle_trust_list(request.params).await,
            ControlMethod::TrustSetLevel => self.handle_trust_set_level(request.params).await,
            ControlMethod::TrustRemove => self.handle_trust_remove(request.params).await,

            // 2.5 Transfers
            ControlMethod::TransferCreateDraft => {
                self.handle_transfer_create_draft(client_session_id, request.params)
                    .await
            }
            ControlMethod::TransferUpdateDraft => {
                self.handle_transfer_update_draft(request.params).await
            }
            ControlMethod::TransferSubmitDraft => {
                self.handle_transfer_submit_draft(client_session_id, request.params)
                    .await
            }
            ControlMethod::TransferCreateAndSend => {
                self.handle_transfer_create_and_send(client_session_id, request.params)
                    .await
            }
            ControlMethod::TransferRetry => {
                self.handle_transfer_retry(client_session_id, request.params)
                    .await
            }
            ControlMethod::TransferAccept => self.handle_transfer_accept(request.params).await,
            ControlMethod::TransferReject => self.handle_transfer_reject(request.params).await,
            ControlMethod::TransferCancel => self.handle_transfer_cancel(request.params).await,
            ControlMethod::TransferGet => self.handle_transfer_get(request.params).await,
            ControlMethod::TransferList => self.handle_transfer_list(request.params).await,
            ControlMethod::TransferDeleteHistory => {
                self.handle_transfer_delete_history(request.params).await
            }
            ControlMethod::TransferClearHistory => {
                self.handle_transfer_clear_history(request.params).await
            }

            // 2.6 Web Sessions
            ControlMethod::WebSessionCreate => {
                self.handle_web_session_create(client_session_id, request.params)
                    .await
            }
            ControlMethod::WebSessionApprovePeer => {
                self.handle_web_session_approve_peer(request.params).await
            }
            ControlMethod::WebSessionRejectPeer => {
                self.handle_web_session_reject_peer(request.params).await
            }
            ControlMethod::WebSessionClose => self.handle_web_session_close(request.params).await,
            ControlMethod::WebSessionList => self.handle_web_session_list(request.params).await,

            // 2.7 Events
            ControlMethod::EventsSubscribe => {
                self.handle_events_subscribe(client_session_id, request.params)
                    .await
            }
            ControlMethod::EventsUnsubscribe => {
                self.handle_events_unsubscribe(request.params).await
            }

            // 2.8 Runtime Instance & Client Attachment
            ControlMethod::RuntimeInfo => self.handle_runtime_info(),
            ControlMethod::RuntimeAttach => self.handle_runtime_attach(request.params).await,
            ControlMethod::RuntimeDetach => {
                self.handle_runtime_detach(client_session_id, request.params)
                    .await
            }
            ControlMethod::RuntimeShutdown => self.handle_runtime_shutdown(request.params).await,
        };

        match outcome {
            Ok(result) => ControlResponse::ok(request_id, result),
            Err(err) => ControlResponse::err(request_id, err),
        }
    }

    // -------------------------------------------------------------------------
    // 2.1 Identity, Settings & Capabilities
    // -------------------------------------------------------------------------

    async fn handle_identity_get(&self) -> CoreResult<Value> {
        let state = self.state.lock().await;
        Ok(public_identity_json(&state.identity))
    }

    async fn handle_identity_update_display_name(
        &self,
        params: Option<Value>,
    ) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            display_name: String,
        }
        let params: Params = parse_params(params)?;
        let trimmed = params.display_name.trim();
        if trimmed.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "display_name must not be empty",
            ));
        }
        if trimmed.chars().count() > MAX_DISPLAY_NAME_LEN {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("display_name must not exceed {MAX_DISPLAY_NAME_LEN} characters"),
            ));
        }
        if trimmed.chars().any(|c| c.is_control()) {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "display_name must not contain control characters",
            ));
        }

        let mut state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;

        let mut updated = state.identity.clone();
        updated.display_name = trimmed.to_string();
        updated.updated_at = current_timestamp_ms();
        self.store.save_identity(&updated).await?;
        state.identity = updated.clone();
        let discoverable = state.settings.discoverable;
        let discovery_active = state.discovery_active;
        let response = public_identity_json(&state.identity);
        drop(state);

        self.lan_server
            .update_display_name(updated.display_name.clone())
            .await;
        lan_flow::sync_mdns_advertisement(self, &updated, discoverable, discovery_active);
        quick_share_flow::sync_quick_share_advertisement(
            self,
            &updated,
            discoverable,
            discovery_active,
        )
        .await;
        airdrop_flow::sync_airdrop_advertisement(self, &updated, discoverable, discovery_active)
            .await;

        Ok(response)
    }

    async fn handle_settings_get(&self) -> CoreResult<Value> {
        let state = self.state.lock().await;
        to_json_value(&state.settings)
    }

    async fn handle_settings_update(self: &Arc<Self>, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct ProtocolConfigUpdate {
            protocol: ProtocolKind,
            #[serde(default)]
            enabled: Option<bool>,
            #[serde(default)]
            require_pin: Option<bool>,
            #[serde(default)]
            pin: Option<String>,
        }

        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            auto_accept_policy: Option<AutoAcceptPolicy>,
            #[serde(default)]
            conflict_policy: Option<ConflictPolicy>,
            #[serde(default)]
            receive_directory: Option<String>,
            #[serde(default)]
            discoverable: Option<bool>,
            #[serde(default)]
            allow_encrypted_relay: Option<bool>,
            #[serde(default, deserialize_with = "deserialize_double_option")]
            relay_endpoint: Option<Option<String>>,
            #[serde(default)]
            allow_web_sessions: Option<bool>,
            #[serde(default)]
            offer_timeout_seconds: Option<u32>,
            #[serde(default, deserialize_with = "deserialize_double_option")]
            max_auto_accept_bytes: Option<Option<u64>>,
            #[serde(default)]
            keep_history_limit: Option<u32>,
            #[serde(default)]
            auto_save_media_to_gallery: Option<bool>,
            #[serde(default)]
            auto_copy_trusted_clipboard_snapshot: Option<bool>,
            #[serde(default)]
            protocol_configs: Option<Vec<ProtocolConfigUpdate>>,
        }

        let params: Params = parse_params(params)?;

        // Pre-validate scalar fields before locking/mutating.
        if let Some(ref dir) = params.receive_directory {
            validate_canonical_absolute_path("receive_directory", dir)?;
            validate_writable_directory(Path::new(dir))?;
        }
        if let Some(Some(ref endpoint)) = params.relay_endpoint {
            if endpoint.trim().is_empty() {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "relay_endpoint must not be empty",
                ));
            }
        }
        if let Some(timeout) = params.offer_timeout_seconds {
            if timeout == 0 {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "offer_timeout_seconds must be greater than zero",
                ));
            }
        }

        let mut state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;

        let mut next_settings = state.settings.clone();
        if let Some(policy) = params.auto_accept_policy {
            next_settings.auto_accept_policy = policy;
        }
        if let Some(policy) = params.conflict_policy {
            next_settings.conflict_policy = policy;
        }
        if let Some(dir) = params.receive_directory {
            next_settings.receive_directory = dir;
        }
        if let Some(discoverable) = params.discoverable {
            next_settings.discoverable = discoverable;
        }
        if let Some(allow_relay) = params.allow_encrypted_relay {
            next_settings.allow_encrypted_relay = allow_relay;
        }
        if let Some(relay_endpoint) = params.relay_endpoint {
            next_settings.relay_endpoint = relay_endpoint.map(|ep| ep.trim().to_string());
        }
        if let Some(allow_web) = params.allow_web_sessions {
            next_settings.allow_web_sessions = allow_web;
        }
        if let Some(timeout) = params.offer_timeout_seconds {
            next_settings.offer_timeout_seconds = timeout;
        }
        if let Some(max_bytes) = params.max_auto_accept_bytes {
            next_settings.max_auto_accept_bytes = max_bytes;
        }
        if let Some(keep_limit) = params.keep_history_limit {
            next_settings.keep_history_limit = keep_limit;
        }
        if let Some(auto_save) = params.auto_save_media_to_gallery {
            next_settings.auto_save_media_to_gallery = auto_save;
        }
        if let Some(auto_copy) = params.auto_copy_trusted_clipboard_snapshot {
            next_settings.auto_copy_trusted_clipboard_snapshot = auto_copy;
        }

        // Validate all protocol_configs updates atomically before applying any side effects.
        enum PinAction {
            Unchanged,
            Set(String),
            Clear,
        }
        struct PlannedProtoChange {
            protocol: ProtocolKind,
            prev_enabled: bool,
            new_enabled: bool,
            new_require_pin: bool,
            new_pin_configured: bool,
            pin_action: PinAction,
        }

        let mut planned_changes: Vec<PlannedProtoChange> = Vec::new();
        if let Some(updates) = params.protocol_configs {
            let mut seen = HashSet::new();
            for update in updates {
                if !seen.insert(update.protocol) {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!("duplicate protocol_configs entry for '{}'", update.protocol),
                    ));
                }

                let existing = next_settings
                    .protocol_configs
                    .iter()
                    .find(|cfg| cfg.protocol == update.protocol)
                    .cloned()
                    .unwrap_or_else(|| {
                        dazzdrop_core::ProtocolAdapterConfig::default_for(update.protocol)
                    });

                let current_adapter_state = state.adapters.get(update.protocol).state();
                let host_status = current_adapter_state.status;
                let caps = ProtocolAdapterCapabilities::for_protocol(update.protocol);

                let new_enabled = update.enabled.unwrap_or(existing.enabled);
                let new_require_pin = update.require_pin.unwrap_or(existing.require_pin);

                // Any attempt to pass `pin` or set `require_pin` on an adapter without
                // PIN verification support is rejected with ADAPTER_CAPABILITY_UNSUPPORTED.
                if !caps.supports_pin_verification && (new_require_pin || update.pin.is_some()) {
                    return Err(CoreError::new(
                        ErrorCode::AdapterCapabilityUnsupported,
                        format!(
                            "protocol '{}' does not support PIN verification",
                            update.protocol
                        ),
                    ));
                }

                let (pin_provided_non_empty, pin_action, new_pin_configured) = match update.pin {
                    Some(raw_pin) => {
                        if raw_pin.trim().is_empty() {
                            if new_require_pin {
                                return Err(CoreError::new(
                                    ErrorCode::InvalidArgument,
                                    "pin must not be empty when require_pin is enabled",
                                ));
                            }
                            (false, PinAction::Clear, false)
                        } else {
                            (true, PinAction::Set(raw_pin), true)
                        }
                    }
                    None => (false, PinAction::Unchanged, existing.pin_configured),
                };

                validate_adapter_config_update(
                    update.protocol,
                    new_enabled,
                    new_require_pin,
                    existing.pin_configured,
                    pin_provided_non_empty,
                    host_status,
                )?;

                planned_changes.push(PlannedProtoChange {
                    protocol: update.protocol,
                    prev_enabled: current_adapter_state.enabled,
                    new_enabled,
                    new_require_pin,
                    new_pin_configured,
                    pin_action,
                });
            }
        }

        // Apply credential updates, adapter enable/disable toggles, and persistence.
        let now = current_timestamp_ms();
        let mut changed_adapters = Vec::new();
        let mut disabled_protocols = Vec::new();
        let mut enabled_protocols = Vec::new();

        for change in planned_changes {
            match change.pin_action {
                PinAction::Set(secret) => {
                    self.credentials
                        .set_secret(&pin_secret_key(change.protocol), &secret)
                        .await?;
                }
                PinAction::Clear => {
                    let _ = self
                        .credentials
                        .delete_secret(&pin_secret_key(change.protocol))
                        .await?;
                }
                PinAction::Unchanged => {}
            }

            if change.new_enabled != change.prev_enabled {
                let updated_adapter = state
                    .adapters
                    .set_enabled(change.protocol, change.new_enabled)?;
                if change.prev_enabled && !updated_adapter.enabled {
                    disabled_protocols.push(change.protocol);
                } else if !change.prev_enabled && updated_adapter.enabled {
                    enabled_protocols.push(change.protocol);
                }
                changed_adapters.push(updated_adapter);
            }

            if let Some(cfg) = next_settings
                .protocol_configs
                .iter_mut()
                .find(|cfg| cfg.protocol == change.protocol)
            {
                cfg.enabled = change.new_enabled;
                cfg.require_pin = change.new_require_pin;
                cfg.pin_configured = change.new_pin_configured;
            }
        }

        next_settings.updated_at = now;
        self.store.save_settings(&next_settings).await?;
        state.settings = next_settings;
        let discoverable = state.settings.discoverable;
        let discovery_active = state.discovery_active;
        let allow_web_sessions = state.settings.allow_web_sessions;
        let identity_snapshot = state.identity.clone();
        lan_flow::sync_mdns_advertisement(self, &state.identity, discoverable, discovery_active);

        for protocol in &disabled_protocols {
            self.cancel_inflight_transfers_for_protocol(&mut state, *protocol, now)
                .await?;
        }
        for adapter_state in changed_adapters {
            state.events.broadcast(
                now,
                EventKind::AdapterStateChanged,
                to_json_value(&adapter_state)?,
            );
        }

        let response = to_json_value(&state.settings)?;
        drop(state);

        if disabled_protocols.contains(&ProtocolKind::Localsend) {
            localsend_flow::stop_localsend_runtime(self).await;
        } else if enabled_protocols.contains(&ProtocolKind::Localsend) {
            let _ = localsend_flow::start_localsend_runtime(self).await;
        }
        localsend_flow::sync_localsend_discoverable(self, discoverable, discovery_active).await;
        if disabled_protocols.contains(&ProtocolKind::QuickShare) {
            quick_share_flow::stop_quick_share_runtime(self).await;
        } else if enabled_protocols.contains(&ProtocolKind::QuickShare) {
            let _ = quick_share_flow::start_quick_share_runtime(self).await;
        }
        quick_share_flow::sync_quick_share_advertisement(
            self,
            &identity_snapshot,
            discoverable,
            discovery_active,
        )
        .await;
        if disabled_protocols.contains(&ProtocolKind::Airdrop) {
            airdrop_flow::stop_airdrop_runtime(self).await;
        } else if enabled_protocols.contains(&ProtocolKind::Airdrop) {
            let _ = airdrop_flow::start_airdrop_runtime(self).await;
        }
        airdrop_flow::sync_airdrop_advertisement(
            self,
            &identity_snapshot,
            discoverable,
            discovery_active,
        )
        .await;
        if allow_web_sessions {
            let _ = web_flow::ensure_web_server_started(self).await;
        }

        Ok(response)
    }

    fn handle_transport_get_capabilities(&self) -> CoreResult<Value> {
        let capabilities: Vec<ChannelCapabilities> = ChannelKind::ALL
            .into_iter()
            .map(ChannelCapabilities::for_channel)
            .collect();
        to_json_value(&capabilities)
    }

    // -------------------------------------------------------------------------
    // 2.2 Protocol Adapters
    // -------------------------------------------------------------------------

    async fn handle_adapter_list(&self) -> CoreResult<Value> {
        let state = self.state.lock().await;
        let list = state.adapters.list_states();
        to_json_value(&list)
    }

    async fn handle_adapter_set_enabled(
        self: &Arc<Self>,
        params: Option<Value>,
    ) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            protocol: ProtocolKind,
            enabled: bool,
        }
        let params: Params = parse_params(params)?;

        let (
            payload,
            start_localsend,
            stop_localsend,
            start_quick_share,
            stop_quick_share,
            start_airdrop,
            stop_airdrop,
        ) = {
            let mut state = self.state.lock().await;
            ensure_not_shutting_down(&state)?;

            let was_enabled = state.adapters.get(params.protocol).state().enabled;
            let updated = state
                .adapters
                .set_enabled(params.protocol, params.enabled)?;

            let now = current_timestamp_ms();
            let mut next_settings = state.settings.clone();
            if let Some(cfg) = next_settings
                .protocol_configs
                .iter_mut()
                .find(|cfg| cfg.protocol == params.protocol)
            {
                cfg.enabled = updated.enabled;
            }
            next_settings.updated_at = now;
            self.store.save_settings(&next_settings).await?;
            state.settings = next_settings;
            lan_flow::sync_mdns_advertisement(
                self,
                &state.identity,
                state.settings.discoverable,
                state.discovery_active,
            );

            if was_enabled && !updated.enabled {
                self.cancel_inflight_transfers_for_protocol(&mut state, params.protocol, now)
                    .await?;
            }

            let payload = to_json_value(&updated)?;
            state
                .events
                .broadcast(now, EventKind::AdapterStateChanged, payload.clone());

            let start_ls =
                params.protocol == ProtocolKind::Localsend && !was_enabled && updated.enabled;
            let stop_ls =
                params.protocol == ProtocolKind::Localsend && was_enabled && !updated.enabled;
            let start_qs =
                params.protocol == ProtocolKind::QuickShare && !was_enabled && updated.enabled;
            let stop_qs =
                params.protocol == ProtocolKind::QuickShare && was_enabled && !updated.enabled;
            let start_ad =
                params.protocol == ProtocolKind::Airdrop && !was_enabled && updated.enabled;
            let stop_ad =
                params.protocol == ProtocolKind::Airdrop && was_enabled && !updated.enabled;
            (
                payload, start_ls, stop_ls, start_qs, stop_qs, start_ad, stop_ad,
            )
        };

        if stop_localsend {
            localsend_flow::stop_localsend_runtime(self).await;
        } else if start_localsend {
            let _ = localsend_flow::start_localsend_runtime(self).await;
        }
        if stop_quick_share {
            quick_share_flow::stop_quick_share_runtime(self).await;
        } else if start_quick_share {
            let _ = quick_share_flow::start_quick_share_runtime(self).await;
        }
        if stop_airdrop {
            airdrop_flow::stop_airdrop_runtime(self).await;
        } else if start_airdrop {
            let _ = airdrop_flow::start_airdrop_runtime(self).await;
        }

        Ok(payload)
    }

    // -------------------------------------------------------------------------
    // 2.3 Discovery
    // -------------------------------------------------------------------------

    async fn handle_discovery_start(&self) -> CoreResult<Value> {
        let (identity, discoverable) = {
            let mut state = self.state.lock().await;
            ensure_not_shutting_down(&state)?;
            state.discovery_active = true;
            lan_flow::sync_mdns_advertisement(
                self,
                &state.identity,
                state.settings.discoverable,
                true,
            );
            (state.identity.clone(), state.settings.discoverable)
        };
        let _ = lan_flow::refresh_mdns_discovery(self).await;
        localsend_flow::sync_localsend_discoverable(self, discoverable, true).await;
        quick_share_flow::sync_quick_share_advertisement(self, &identity, discoverable, true).await;
        let _ = quick_share_flow::refresh_quick_share_discovery(self).await;
        airdrop_flow::sync_airdrop_advertisement(self, &identity, discoverable, true).await;
        let _ = airdrop_flow::refresh_airdrop_discovery(self).await;
        lan_flow::probe_missing_trusted_peers(self).await;
        Ok(json!({ "active": true, "ok": true }))
    }

    async fn handle_discovery_stop(&self) -> CoreResult<Value> {
        let (identity, discoverable) = {
            let mut state = self.state.lock().await;
            ensure_not_shutting_down(&state)?;
            state.discovery_active = false;
            lan_flow::sync_mdns_advertisement(
                self,
                &state.identity,
                state.settings.discoverable,
                false,
            );
            (state.identity.clone(), state.settings.discoverable)
        };
        localsend_flow::sync_localsend_discoverable(self, discoverable, false).await;
        quick_share_flow::sync_quick_share_advertisement(self, &identity, discoverable, false)
            .await;
        airdrop_flow::sync_airdrop_advertisement(self, &identity, discoverable, false).await;
        Ok(json!({ "active": false, "ok": true }))
    }

    async fn handle_discovery_refresh(&self) -> CoreResult<Value> {
        let (identity, discoverable, discovery_active) = {
            let state = self.state.lock().await;
            ensure_not_shutting_down(&state)?;
            lan_flow::sync_mdns_advertisement(
                self,
                &state.identity,
                state.settings.discoverable,
                state.discovery_active,
            );
            (
                state.identity.clone(),
                state.settings.discoverable,
                state.discovery_active,
            )
        };
        let mut any_mdns_refreshed = false;
        if discovery_active && lan_flow::refresh_mdns_discovery(self).await {
            any_mdns_refreshed = true;
        }
        localsend_flow::refresh_localsend_discovery(self).await;
        quick_share_flow::sync_quick_share_advertisement(
            self,
            &identity,
            discoverable,
            discovery_active,
        )
        .await;
        if discovery_active && quick_share_flow::refresh_quick_share_discovery(self).await {
            any_mdns_refreshed = true;
        }
        airdrop_flow::sync_airdrop_advertisement(self, &identity, discoverable, discovery_active)
            .await;
        if discovery_active && airdrop_flow::refresh_airdrop_discovery(self).await {
            any_mdns_refreshed = true;
        }
        if any_mdns_refreshed {
            tokio::join!(
                lan_flow::probe_missing_trusted_peers(self),
                tokio::time::sleep(lan_flow::MDNS_REFRESH_SETTLE_WINDOW),
            );
        } else {
            lan_flow::probe_missing_trusted_peers(self).await;
        }
        let now = current_timestamp_ms();
        Ok(json!({ "refreshed_at": now, "ok": true }))
    }

    async fn handle_discovery_list_devices(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            include_offline_trusted: bool,
        }
        let params: Params = parse_params(params)?;
        let devices = lan_flow::list_devices_enriched(self, params.include_offline_trusted).await?;
        to_json_value(&devices)
    }

    async fn handle_discovery_probe_endpoint(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            protocol: Option<ProtocolKind>,
            #[serde(default)]
            endpoint: Option<String>,
            #[serde(default)]
            host: Option<String>,
            #[serde(default)]
            port: Option<u16>,
            #[serde(default)]
            expected_device_id: Option<String>,
        }
        let params: Params = parse_params(params)?;
        let is_http_endpoint = params.endpoint.as_deref().is_some_and(|ep| {
            let lower = ep.trim().to_ascii_lowercase();
            lower.starts_with("http://") || lower.starts_with("https://")
        });
        let device = if params.protocol == Some(ProtocolKind::QuickShare) {
            quick_share_flow::probe_quick_share_endpoint(
                self,
                params.endpoint,
                params.host,
                params.port,
            )
            .await?
        } else if params.protocol == Some(ProtocolKind::Airdrop) {
            airdrop_flow::probe_airdrop_endpoint(self, params.endpoint, params.host, params.port)
                .await?
        } else if params.protocol == Some(ProtocolKind::Localsend) || is_http_endpoint {
            localsend_flow::probe_localsend_endpoint(
                self,
                params.endpoint,
                params.host,
                params.port,
            )
            .await?
        } else {
            lan_flow::probe_endpoint(
                self,
                params.endpoint,
                params.host,
                params.port,
                params.expected_device_id,
            )
            .await?
        };
        to_json_value(&device)
    }

    // -------------------------------------------------------------------------
    // 2.4 Trust & Pairing
    // -------------------------------------------------------------------------

    async fn handle_pairing_create_invitation(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            _allow_relay: Option<bool>,
            #[serde(default)]
            ttl_seconds: Option<u32>,
        }
        let params: Params = parse_params(params)?;
        lan_flow::pairing_create_invitation(self, params.ttl_seconds).await
    }

    async fn handle_pairing_join(self: &Arc<Self>, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            qr_payload: Option<String>,
            #[serde(default)]
            pairing_code: Option<String>,
            #[serde(default)]
            peer_device_id: Option<String>,
        }
        let params: Params = parse_params(params)?;
        lan_flow::pairing_join(
            self,
            params.qr_payload,
            params.pairing_code,
            params.peer_device_id,
        )
        .await
    }

    async fn handle_pairing_confirm(self: &Arc<Self>, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            pairing_id: String,
            #[serde(default)]
            expected_key_fingerprint: Option<String>,
        }
        let params: Params = parse_params(params)?;
        lan_flow::pairing_confirm(
            self,
            &params.pairing_id,
            params.expected_key_fingerprint.as_deref(),
        )
        .await
    }

    async fn handle_pairing_reject(self: &Arc<Self>, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            pairing_id: String,
            #[serde(default)]
            _reason: Option<String>,
        }
        let params: Params = parse_params(params)?;
        lan_flow::pairing_reject(self, &params.pairing_id).await
    }

    async fn handle_trust_list(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            trust_level: Option<TrustLevel>,
        }
        let params: Params = parse_params(params)?;
        let records = self.store.list_trust_records(params.trust_level).await?;
        to_json_value(&records)
    }

    async fn handle_trust_set_level(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            device_id: String,
            trust_level: TrustLevel,
            #[serde(default)]
            reset_key_pinning: Option<bool>,
            #[serde(default)]
            expected_public_key: Option<String>,
            #[serde(default)]
            display_name_snapshot: Option<String>,
            #[serde(default)]
            device_kind: Option<DeviceKind>,
            #[serde(default)]
            protocol: Option<ProtocolKind>,
        }
        let params: Params = parse_params(params)?;
        let device_id = params.device_id.trim();
        if device_id.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "device_id must not be empty",
            ));
        }
        if let Some(protocol) = params.protocol {
            if protocol != ProtocolKind::Dazzdrop {
                return Err(CoreError::new(
                    ErrorCode::AdapterCapabilityUnsupported,
                    format!("trust.set_level is strictly scoped to dazzdrop (got '{protocol}')"),
                ));
            }
        }
        ensure_dazzdrop_device_id(device_id)?;

        if params.device_kind == Some(DeviceKind::WebGuest) {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "trust.set_level cannot be invoked on ephemeral web_guest devices",
            ));
        }

        let mut state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;

        let now = current_timestamp_ms();
        let existing = self.store.get_trust_record(device_id).await?;

        let updated = match params.trust_level {
            TrustLevel::Trusted => {
                let mut record = existing.ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!(
                            "cannot trust device '{device_id}' without an existing pinned pairing record"
                        ),
                    )
                })?;

                if params.reset_key_pinning == Some(true) {
                    let expected_pk = params
                        .expected_public_key
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            CoreError::new(
                                ErrorCode::InvalidArgument,
                                "reset_key_pinning requires a non-empty expected_public_key",
                            )
                        })?;
                    record.pinned_public_key = Some(expected_pk.to_string());
                    if let Ok(pk_bytes) = decode_public_key_b64(expected_pk) {
                        record.key_fingerprint = Some(compute_key_fingerprint(&pk_bytes));
                    }
                    record.last_verified_at = Some(now);
                }

                if record
                    .pinned_public_key
                    .as_deref()
                    .is_none_or(|k| k.trim().is_empty())
                {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        "cannot set trust_level=trusted without a pinned public key",
                    ));
                }

                record.trust_level = TrustLevel::Trusted;
                record.updated_at = now;
                record
            }
            TrustLevel::Blocked => match existing {
                Some(mut record) => {
                    record.trust_level = TrustLevel::Blocked;
                    record.updated_at = now;
                    record
                }
                None => TrustRecord {
                    device_id: device_id.to_string(),
                    display_name_snapshot: params
                        .display_name_snapshot
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(device_id)
                        .to_string(),
                    device_kind: params.device_kind.unwrap_or(DeviceKind::Desktop),
                    pinned_public_key: None,
                    key_fingerprint: None,
                    trust_level: TrustLevel::Blocked,
                    paired_via: None,
                    paired_at: None,
                    created_at: now,
                    updated_at: now,
                    last_verified_at: None,
                    last_lan_endpoints: Vec::new(),
                },
            },
            TrustLevel::Untrusted => {
                let mut record = existing.ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::PeerNotFound,
                        format!("trust record for device '{device_id}' not found"),
                    )
                })?;
                record.trust_level = TrustLevel::Untrusted;
                record.updated_at = now;
                record
            }
        };

        self.store
            .upsert_trust_record(ProtocolKind::Dazzdrop, &updated)
            .await?;

        // Blocking an dazzdrop peer immediately aborts active dazzdrop transfers
        // (`specs/protocol.md` §2.4).
        if updated.trust_level == TrustLevel::Blocked {
            self.abort_transfers_for_blocked_peer(&mut state, device_id, now)
                .await?;
        }
        drop(state);

        let _ = lan_flow::refresh_live_devices_trust(self).await;

        to_json_value(&updated)
    }

    async fn handle_trust_remove(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            device_id: String,
        }
        let params: Params = parse_params(params)?;
        let device_id = params.device_id.trim();
        if device_id.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "device_id must not be empty",
            ));
        }
        ensure_dazzdrop_device_id(device_id)?;

        let state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;
        drop(state);

        let removed = self.store.remove_trust_record(device_id).await?;
        if removed {
            let _ = lan_flow::refresh_live_devices_trust(self).await;
        }
        Ok(json!({ "device_id": device_id, "removed": removed }))
    }

    // -------------------------------------------------------------------------
    // 2.5 Transfers
    // -------------------------------------------------------------------------

    async fn handle_transfer_create_draft(
        &self,
        client_session_id: &str,
        params: Option<Value>,
    ) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            items: Vec<DraftItemInput>,
            #[serde(default)]
            target_protocol: Option<ProtocolKind>,
            #[serde(default)]
            detach_on_disconnect: Option<bool>,
        }
        let params: Params = parse_params(params)?;
        let detach_on_disconnect = params.detach_on_disconnect.unwrap_or(false);

        if detach_on_disconnect && self.owner_kind == RuntimeOwnerKind::CliEphemeral {
            return Err(CoreError::new(
                ErrorCode::RuntimeDetachUnsupported,
                "detach_on_disconnect=true requires a persistent desktop or daemon runtime owner",
            ));
        }

        let transfer_id = Uuid::new_v4().to_string();
        let items = build_draft_items(&transfer_id, &params.items)?;
        let total_bytes: u64 = items.iter().map(|i| i.size_bytes).sum();
        let now = current_timestamp_ms();

        let transfer = Transfer {
            transfer_id: transfer_id.clone(),
            direction: TransferDirection::Outgoing,
            state: TransferState::Draft,
            protocol: None,
            target_protocol: params.target_protocol,
            peer_device_id: None,
            peer_display_name: None,
            channel: None,
            verification_code: None,
            web_session_id: None,
            conflict_policy_applied: None,
            receive_directory_applied: None,
            item_count: items.len() as u32,
            total_bytes,
            transferred_bytes: 0,
            error_code: None,
            error_message: None,
            expires_at: None,
            created_at: now,
            started_at: None,
            finished_at: None,
        };

        let mut state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;

        self.store.save_transfer_with_items(&transfer, &items)?;
        state.transfer_owners.insert(
            transfer_id,
            TransferOwnership {
                owner_session_id: client_session_id.to_string(),
                detach_on_disconnect,
            },
        );
        state.events.broadcast(
            now,
            EventKind::TransferStateChanged,
            transfer_state_changed_payload(&transfer, None),
        );

        transfer_with_items_json(&transfer, &items)
    }

    async fn handle_transfer_update_draft(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            transfer_id: String,
            #[serde(default)]
            add_items: Vec<DraftItemInput>,
            #[serde(default)]
            remove_item_ids: Vec<String>,
            #[serde(default, deserialize_with = "deserialize_double_option")]
            target_protocol: Option<Option<ProtocolKind>>,
        }
        let params: Params = parse_params(params)?;
        if params.transfer_id.trim().is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "transfer_id must not be empty",
            ));
        }

        let new_items = build_draft_items(&params.transfer_id, &params.add_items)?;

        let state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;

        let mut transfer = self
            .store
            .get_transfer(&params.transfer_id)
            .await?
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::TransferNotFound,
                    format!("transfer '{}' not found", params.transfer_id),
                )
            })?;

        if transfer.state != TransferState::Draft {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "transfer '{}' is in state {} and cannot be updated as a draft",
                    transfer.transfer_id, transfer.state
                ),
            ));
        }

        let mut items = self
            .store
            .list_transfer_items(&transfer.transfer_id)
            .await?;
        if !params.remove_item_ids.is_empty() {
            let remove_set: HashSet<&str> =
                params.remove_item_ids.iter().map(String::as_str).collect();
            items.retain(|it| !remove_set.contains(it.item_id.as_str()));
        }
        items.extend(new_items);

        transfer.item_count = items.len() as u32;
        transfer.total_bytes = items.iter().map(|i| i.size_bytes).sum();
        if let Some(target_proto) = params.target_protocol {
            transfer.target_protocol = target_proto;
        }

        self.store.save_transfer_with_items(&transfer, &items)?;
        transfer_with_items_json(&transfer, &items)
    }

    async fn handle_transfer_submit_draft(
        self: &Arc<Self>,
        client_session_id: &str,
        params: Option<Value>,
    ) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Target {
            #[serde(default)]
            peer_device_id: Option<String>,
            #[serde(default)]
            web_session_id: Option<String>,
        }
        #[derive(Deserialize)]
        struct Params {
            transfer_id: String,
            target: Target,
            #[serde(default)]
            protocol: Option<ProtocolKind>,
            #[serde(default)]
            preferred_channel: Option<ChannelKind>,
            #[serde(default)]
            verification_pin: Option<String>,
            #[serde(default)]
            detach_on_disconnect: Option<bool>,
        }
        let params: Params = parse_params(params)?;
        let (transfer, items, effective_detach) = {
            let state = self.state.lock().await;
            ensure_not_shutting_down(&state)?;

            let transfer = self
                .store
                .get_transfer(&params.transfer_id)
                .await?
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::TransferNotFound,
                        format!("transfer '{}' not found", params.transfer_id),
                    )
                })?;

            if transfer.state != TransferState::Draft {
                return Err(CoreError::new(
                    ErrorCode::InvalidStateTransition,
                    format!(
                        "transfer '{}' is in state {} and cannot be submitted as a draft",
                        transfer.transfer_id, transfer.state
                    ),
                ));
            }

            let inherited_detach = state
                .transfer_owners
                .get(&transfer.transfer_id)
                .is_some_and(|o| o.detach_on_disconnect);
            let effective_detach = params.detach_on_disconnect.unwrap_or(inherited_detach);
            if effective_detach && self.owner_kind == RuntimeOwnerKind::CliEphemeral {
                return Err(CoreError::new(
                    ErrorCode::RuntimeDetachUnsupported,
                    "detach_on_disconnect=true requires a persistent desktop or daemon runtime owner",
                ));
            }

            let items = self
                .store
                .list_transfer_items(&transfer.transfer_id)
                .await?;
            if items.is_empty() {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "cannot submit draft transfer with zero items",
                ));
            }

            (transfer, items, effective_detach)
        };

        if let Some(ref ws_id) = params.target.web_session_id {
            let (submitted, expanded_items) = web_flow::start_outgoing_web_transfer(
                self,
                client_session_id,
                transfer,
                items,
                ws_id.trim(),
                params.protocol,
                effective_detach,
            )
            .await?;
            return transfer_with_items_json(&submitted, &expanded_items);
        }

        let Some(peer_id) = params
            .target
            .peer_device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "target must specify peer_device_id or web_session_id",
            ));
        };

        let (submitted, expanded_items) = lan_flow::start_outgoing_lan_transfer(
            self,
            client_session_id,
            transfer,
            items,
            peer_id,
            params.protocol,
            params.preferred_channel,
            params.verification_pin,
            effective_detach,
        )
        .await?;

        transfer_with_items_json(&submitted, &expanded_items)
    }

    async fn handle_transfer_create_and_send(
        self: &Arc<Self>,
        client_session_id: &str,
        params: Option<Value>,
    ) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Target {
            #[serde(default)]
            peer_device_id: Option<String>,
            #[serde(default)]
            web_session_id: Option<String>,
        }
        #[derive(Deserialize)]
        struct Params {
            target: Target,
            items: Vec<DraftItemInput>,
            #[serde(default)]
            protocol: Option<ProtocolKind>,
            #[serde(default)]
            preferred_channel: Option<ChannelKind>,
            #[serde(default)]
            verification_pin: Option<String>,
            #[serde(default)]
            detach_on_disconnect: Option<bool>,
        }
        let params: Params = parse_params(params)?;
        let detach_on_disconnect = params.detach_on_disconnect.unwrap_or(false);
        if detach_on_disconnect && self.owner_kind == RuntimeOwnerKind::CliEphemeral {
            return Err(CoreError::new(
                ErrorCode::RuntimeDetachUnsupported,
                "detach_on_disconnect=true requires a persistent desktop or daemon runtime owner",
            ));
        }
        if params.items.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "transfer.create_and_send requires at least one item",
            ));
        }

        let transfer_id = Uuid::new_v4().to_string();
        // Validate canonical paths / UTF-8 payloads before checking peer availability.
        let raw_items = build_draft_items(&transfer_id, &params.items)?;

        let now = current_timestamp_ms();
        let total_bytes: u64 = raw_items.iter().map(|i| i.size_bytes).sum();
        let transfer = Transfer {
            transfer_id,
            direction: TransferDirection::Outgoing,
            state: TransferState::Draft,
            protocol: None,
            target_protocol: params.protocol,
            peer_device_id: None,
            peer_display_name: None,
            channel: None,
            verification_code: None,
            web_session_id: None,
            conflict_policy_applied: None,
            receive_directory_applied: None,
            item_count: raw_items.len() as u32,
            total_bytes,
            transferred_bytes: 0,
            error_code: None,
            error_message: None,
            expires_at: None,
            created_at: now,
            started_at: None,
            finished_at: None,
        };

        if let Some(ref ws_id) = params.target.web_session_id {
            let (submitted, expanded_items) = web_flow::start_outgoing_web_transfer(
                self,
                client_session_id,
                transfer,
                raw_items,
                ws_id.trim(),
                params.protocol,
                detach_on_disconnect,
            )
            .await?;
            return transfer_with_items_json(&submitted, &expanded_items);
        }

        let Some(peer_id) = params
            .target
            .peer_device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "target must specify peer_device_id or web_session_id",
            ));
        };

        let (submitted, expanded_items) = lan_flow::start_outgoing_lan_transfer(
            self,
            client_session_id,
            transfer,
            raw_items,
            peer_id,
            params.protocol,
            params.preferred_channel,
            params.verification_pin,
            detach_on_disconnect,
        )
        .await?;

        transfer_with_items_json(&submitted, &expanded_items)
    }

    async fn handle_transfer_retry(
        self: &Arc<Self>,
        client_session_id: &str,
        params: Option<Value>,
    ) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            transfer_id: String,
            #[serde(default)]
            include_completed: bool,
            #[serde(default)]
            protocol: Option<ProtocolKind>,
            #[serde(default)]
            preferred_channel: Option<ChannelKind>,
            #[serde(default)]
            verification_pin: Option<String>,
            #[serde(default)]
            detach_on_disconnect: Option<bool>,
        }
        let params: Params = parse_params(params)?;
        let detach_on_disconnect = params.detach_on_disconnect.unwrap_or(false);
        if detach_on_disconnect && self.owner_kind == RuntimeOwnerKind::CliEphemeral {
            return Err(CoreError::new(
                ErrorCode::RuntimeDetachUnsupported,
                "detach_on_disconnect=true requires a persistent desktop or daemon runtime owner",
            ));
        }

        let orig = self
            .store
            .get_transfer(&params.transfer_id)
            .await?
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::TransferNotFound,
                    format!("transfer '{}' not found", params.transfer_id),
                )
            })?;

        if orig.direction != TransferDirection::Outgoing {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "transfer '{}' is not an outgoing transfer and cannot be retried",
                    orig.transfer_id
                ),
            ));
        }
        if !matches!(
            orig.state,
            TransferState::Failed | TransferState::Cancelled | TransferState::Expired
        ) {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "transfer '{}' in state {} cannot be retried (expected failed, cancelled, or expired)",
                    orig.transfer_id, orig.state
                ),
            ));
        }

        let peer_id = orig.peer_device_id.as_deref().ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "transfer '{}' has no peer_device_id to retry",
                    orig.transfer_id
                ),
            )
        })?;

        let orig_items = self.store.list_transfer_items(&orig.transfer_id).await?;
        let is_item_completed = |it: &TransferItem| -> bool {
            match it.kind {
                ItemKind::File => it.sha256.is_some() && it.transferred_bytes >= it.size_bytes,
                ItemKind::Text | ItemKind::Link => it.sha256.is_some(),
                ItemKind::Directory => false,
            }
        };

        let mut selected: Vec<TransferItem> = if params.include_completed {
            orig_items.clone()
        } else {
            let unfinished_files: Vec<&TransferItem> = orig_items
                .iter()
                .filter(|it| it.kind != ItemKind::Directory && !is_item_completed(it))
                .collect();
            let needed_dir_prefixes: Vec<String> = unfinished_files
                .iter()
                .filter_map(|it| it.relative_path.as_deref())
                .map(|rel| rel.to_string())
                .collect();
            orig_items
                .iter()
                .filter(|it| match it.kind {
                    ItemKind::Directory => {
                        let Some(dir_rel) = it.relative_path.as_deref() else {
                            return false;
                        };
                        let prefix = format!("{dir_rel}/");
                        needed_dir_prefixes.iter().any(|p| p.starts_with(&prefix))
                    }
                    _ => !is_item_completed(it),
                })
                .cloned()
                .collect()
        };

        if selected.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "all items in transfer '{}' already completed; pass include_completed=true to resend all",
                    orig.transfer_id
                ),
            ));
        }

        // Verify remaining file/directory source paths exist and are readable.
        let mut missing_item_ids: Vec<String> = Vec::new();
        for it in &selected {
            if matches!(it.kind, ItemKind::File | ItemKind::Directory) {
                match it.source_path.as_deref() {
                    Some(src) if Path::new(src).exists() => {}
                    _ => missing_item_ids.push(it.item_id.clone()),
                }
            }
        }
        if !missing_item_ids.is_empty() {
            return Err(CoreError::new(
                ErrorCode::StorageItemNotFound,
                format!(
                    "{} source item(s) are no longer available for retry",
                    missing_item_ids.len()
                ),
            )
            .with_details(json!({ "missing_item_ids": missing_item_ids })));
        }

        // Check for a live short-TTL resume token for the same peer and channel (`dazzdrop` only).
        let effective_protocol = params.protocol.or(orig.protocol).or(orig.target_protocol);
        let resume_token = if effective_protocol == Some(ProtocolKind::Dazzdrop) {
            let now = current_timestamp_ms();
            let mut state = self.state.lock().await;
            state
                .sender_resume_entries
                .retain(|_, e| e.expires_at > now);
            state
                .sender_resume_entries
                .get(&orig.transfer_id)
                .filter(|e| {
                    e.peer_device_id == peer_id
                        && orig.channel.is_none_or(|c| c == e.channel)
                        && params.preferred_channel.is_none_or(|c| c == e.channel)
                        && e.expires_at > now
                })
                .map(|e| e.resume_token.clone())
        } else {
            None
        };

        let new_transfer_id = Uuid::new_v4().to_string();
        for it in &mut selected {
            // Preserve item_id when resuming so receiver can match retained `.part` files.
            if resume_token.is_none() {
                it.item_id = Uuid::new_v4().to_string();
            }
            it.transfer_id = new_transfer_id.clone();
            it.transferred_bytes = 0;
            it.sha256 = None;
            it.final_path = None;
            it.conflict_resolution = None;
        }

        let now = current_timestamp_ms();
        let total_bytes: u64 = selected.iter().map(|i| i.size_bytes).sum();
        let new_transfer = Transfer {
            transfer_id: new_transfer_id,
            direction: TransferDirection::Outgoing,
            state: TransferState::Draft,
            protocol: None,
            target_protocol: effective_protocol,
            peer_device_id: None,
            peer_display_name: None,
            channel: None,
            verification_code: None,
            web_session_id: None,
            conflict_policy_applied: None,
            receive_directory_applied: None,
            item_count: selected.len() as u32,
            total_bytes,
            transferred_bytes: 0,
            error_code: None,
            error_message: None,
            expires_at: None,
            created_at: now,
            started_at: None,
            finished_at: None,
        };

        let (submitted, expanded_items) = lan_flow::start_outgoing_lan_transfer_with_resume(
            self,
            client_session_id,
            new_transfer,
            selected,
            peer_id,
            effective_protocol,
            params.preferred_channel,
            params.verification_pin,
            detach_on_disconnect,
            resume_token,
        )
        .await?;

        transfer_with_items_json(&submitted, &expanded_items)
    }

    async fn handle_transfer_accept(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            transfer_id: String,
            #[serde(default)]
            receive_directory: Option<String>,
            #[serde(default)]
            conflict_policy: Option<ConflictPolicy>,
            #[serde(default)]
            verification_code_confirmed: Option<bool>,
            #[serde(default)]
            accepted_item_ids: Option<Vec<String>>,
        }
        let params: Params = parse_params(params)?;
        if let Some(ref dir) = params.receive_directory {
            validate_canonical_absolute_path("receive_directory", dir)?;
            validate_writable_directory(Path::new(dir))?;
        }

        let transfer = lan_flow::accept_incoming_transfer(
            self,
            &params.transfer_id,
            params.receive_directory,
            params.conflict_policy,
            params.verification_code_confirmed,
            params.accepted_item_ids,
        )
        .await?;
        let items = self
            .store
            .list_transfer_items(&transfer.transfer_id)
            .await?;
        transfer_with_items_json(&transfer, &items)
    }

    async fn handle_transfer_reject(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            transfer_id: String,
            #[serde(default)]
            reason_code: Option<ErrorCode>,
            #[serde(default)]
            _reason: Option<String>,
        }
        let params: Params = parse_params(params)?;
        let transfer =
            lan_flow::reject_incoming_transfer(self, &params.transfer_id, params.reason_code)
                .await?;
        to_json_value(&transfer)
    }

    async fn handle_transfer_cancel(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            transfer_id: String,
        }
        let params: Params = parse_params(params)?;

        let mut state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;

        let mut transfer = self
            .store
            .get_transfer(&params.transfer_id)
            .await?
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::TransferNotFound,
                    format!("transfer '{}' not found", params.transfer_id),
                )
            })?;

        // `transfer.cancel` is idempotent on already-cancelled transfers (`specs/protocol.md` §2.5).
        if transfer.state == TransferState::Cancelled {
            return to_json_value(&transfer);
        }

        if transfer.state.is_terminal() {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "cannot cancel terminal transfer '{}' in state {}",
                    transfer.transfer_id, transfer.state
                ),
            ));
        }

        let now = current_timestamp_ms();
        let prev = transfer.state;
        TransferState::transition_at(
            &mut transfer,
            TransferState::Cancelled,
            Some(ErrorCode::TransferCancelledLocal),
            now,
        )?;
        transfer.error_message = Some("cancelled by local client".to_string());
        self.store.save_transfer(&transfer).await?;

        state.transfer_owners.remove(&transfer.transfer_id);
        state
            .volatile_verification_codes
            .remove(&transfer.transfer_id);
        state.pending_incoming_offers.remove(&transfer.transfer_id);
        localsend_flow::remove_incoming_session_by_transfer_id(
            &mut state.localsend_incoming_sessions,
            &transfer.transfer_id,
        );
        quick_share_flow::remove_incoming_session_by_transfer_id(
            &mut state.quick_share_incoming_sessions,
            &transfer.transfer_id,
        );
        airdrop_flow::remove_incoming_session_by_transfer_id(
            &mut state.airdrop_incoming_sessions,
            &transfer.transfer_id,
        );
        if let Some(up) = state.web_incoming_uploads.remove(&transfer.transfer_id) {
            let _ = up
                .decision_tx
                .send(web_flow::WebIncomingUploadDecision::Cancelled(
                    ErrorCode::TransferCancelledLocal,
                ));
        }
        state.web_outgoing_downloads.remove(&transfer.transfer_id);
        if let Some(cancel_tx) = state.active_transfer_cancels.remove(&transfer.transfer_id) {
            let _ = cancel_tx.send(true);
        }
        cleanup_transfer_staging_dirs(
            &transfer.transfer_id,
            &state.settings.receive_directory,
            transfer.receive_directory_applied.as_deref(),
        );

        state.events.broadcast(
            now,
            EventKind::TransferStateChanged,
            transfer_state_changed_payload(&transfer, Some(prev)),
        );

        to_json_value(&transfer)
    }

    async fn handle_transfer_get(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            transfer_id: String,
        }
        let params: Params = parse_params(params)?;
        let state = self.state.lock().await;

        let mut transfer = self
            .store
            .get_transfer(&params.transfer_id)
            .await?
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::TransferNotFound,
                    format!("transfer '{}' not found", params.transfer_id),
                )
            })?;

        if transfer.state == TransferState::WaitingAcceptance {
            transfer.verification_code = state
                .volatile_verification_codes
                .get(&transfer.transfer_id)
                .cloned();
        }
        let items = self
            .store
            .list_transfer_items(&transfer.transfer_id)
            .await?;
        transfer_with_items_json(&transfer, &items)
    }

    async fn handle_transfer_list(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            direction: Option<TransferDirection>,
            #[serde(default)]
            states: Option<Vec<TransferState>>,
            #[serde(default)]
            limit: Option<usize>,
            #[serde(default)]
            cursor: Option<String>,
        }
        let params: Params = parse_params(params)?;
        let offset = match params.cursor.as_deref() {
            Some(raw) => raw.parse::<usize>().map_err(|_| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("invalid transfer.list cursor '{raw}'"),
                )
            })?,
            None => 0,
        };

        let all = self.store.list_transfers(None).await?;
        let filtered: Vec<Transfer> = all
            .into_iter()
            .filter(|tr| params.direction.is_none_or(|dir| tr.direction == dir))
            .filter(|tr| {
                params
                    .states
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(&tr.state))
            })
            .collect();

        let total = filtered.len();
        let slice_start = offset.min(total);
        let (page, next_cursor) = match params.limit {
            Some(limit) => {
                let end = slice_start.saturating_add(limit).min(total);
                let next = if end < total {
                    Some(end.to_string())
                } else {
                    None
                };
                (filtered[slice_start..end].to_vec(), next)
            }
            None => (filtered[slice_start..].to_vec(), None),
        };

        Ok(json!({
            "transfers": page,
            "next_cursor": next_cursor,
        }))
    }

    async fn handle_transfer_delete_history(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            transfer_id: String,
        }
        let params: Params = parse_params(params)?;
        let state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;
        drop(state);

        if self
            .store
            .get_transfer(&params.transfer_id)
            .await?
            .is_none()
        {
            return Err(CoreError::new(
                ErrorCode::TransferNotFound,
                format!("transfer '{}' not found", params.transfer_id),
            ));
        }

        let deleted = self
            .store
            .delete_transfer_history(&params.transfer_id)
            .await?;
        Ok(json!({
            "transfer_id": params.transfer_id,
            "deleted": deleted,
        }))
    }

    async fn handle_transfer_clear_history(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            before_timestamp: Option<TimestampMs>,
        }
        let params: Params = parse_params(params)?;
        let state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;
        drop(state);

        let deleted_count = match params.before_timestamp {
            None => self.store.clear_transfer_history().await?,
            Some(cutoff) => {
                let all = self.store.list_transfers(None).await?;
                let mut count = 0usize;
                for tr in all {
                    if tr.state.is_terminal()
                        && tr.finished_at.unwrap_or(tr.created_at) < cutoff
                        && self.store.delete_transfer_history(&tr.transfer_id).await?
                    {
                        count += 1;
                    }
                }
                count
            }
        };

        Ok(json!({ "deleted_count": deleted_count }))
    }

    // -------------------------------------------------------------------------
    // 2.6 Web Sessions
    // -------------------------------------------------------------------------

    async fn handle_web_session_create(
        self: &Arc<Self>,
        client_session_id: &str,
        params: Option<Value>,
    ) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            mode: WebSessionMode,
            #[serde(default)]
            preset_transfer_id: Option<String>,
            #[serde(default)]
            items: Option<Vec<DraftItemInput>>,
            #[serde(default)]
            preferred_channel: Option<ChannelKind>,
            #[serde(default)]
            max_transfers: Option<u32>,
            #[serde(default)]
            ttl_seconds: Option<u32>,
            #[serde(default)]
            detach_on_disconnect: Option<bool>,
        }
        let params: Params = parse_params(params)?;
        let inline_items = match params.items {
            Some(ref raw) => Some(build_draft_items("web-preflight", raw)?),
            None => None,
        };

        let session = web_flow::create_web_session(
            self,
            client_session_id,
            params.mode,
            params.preset_transfer_id,
            inline_items,
            params.preferred_channel,
            params.max_transfers,
            params.ttl_seconds,
            params.detach_on_disconnect.unwrap_or(false),
        )
        .await?;

        to_json_value(&session)
    }

    async fn handle_web_session_approve_peer(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            session_id: String,
            pending_peer_id: String,
        }
        let params: Params = parse_params(params)?;
        let sid = params.session_id.trim();
        let pid = params.pending_peer_id.trim();
        if sid.is_empty() || pid.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "session_id and pending_peer_id must be non-empty",
            ));
        }
        let session = web_flow::approve_web_session_peer(self, sid, pid).await?;
        to_json_value(&session)
    }

    async fn handle_web_session_reject_peer(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            session_id: String,
            pending_peer_id: String,
        }
        let params: Params = parse_params(params)?;
        let sid = params.session_id.trim();
        let pid = params.pending_peer_id.trim();
        if sid.is_empty() || pid.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "session_id and pending_peer_id must be non-empty",
            ));
        }
        let session = web_flow::reject_web_session_peer(self, sid, pid).await?;
        to_json_value(&session)
    }

    async fn handle_web_session_close(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            session_id: String,
        }
        let params: Params = parse_params(params)?;
        let sid = params.session_id.trim();
        if sid.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "session_id must not be empty",
            ));
        }
        let session = web_flow::close_or_expire_web_session(
            self,
            sid,
            dazzdrop_core::WebSessionState::Closed,
            ErrorCode::TransferCancelledLocal,
            "closed by host web_session.close",
        )
        .await?;
        to_json_value(&session)
    }

    async fn handle_web_session_list(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            include_closed: bool,
        }
        let params: Params = parse_params(params)?;
        let sessions = web_flow::list_web_sessions(self, params.include_closed).await;
        to_json_value(&sessions)
    }

    // -------------------------------------------------------------------------
    // 2.7 Events
    // -------------------------------------------------------------------------

    async fn handle_events_subscribe(
        &self,
        client_session_id: &str,
        params: Option<Value>,
    ) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            epoch: Option<String>,
            #[serde(default)]
            last_seq: Option<u64>,
        }
        let params: Params = parse_params(params)?;

        let mut state = self.state.lock().await;
        ensure_not_shutting_down(&state)?;

        let now = current_timestamp_ms();
        let all_transfers = self.store.list_transfers(None).await?;
        let active_transfers: Vec<Transfer> = all_transfers
            .into_iter()
            .filter(|tr| !tr.state.is_terminal())
            .map(|mut tr| {
                if tr.state == TransferState::WaitingAcceptance {
                    tr.verification_code = state
                        .volatile_verification_codes
                        .get(&tr.transfer_id)
                        .cloned();
                }
                tr
            })
            .collect();

        let identity_json = public_identity_json(&state.identity);
        let settings_json = to_json_value(&state.settings)?;
        let adapters_json = to_json_value(&state.adapters.list_states())?;
        let mut live_devices: Vec<&dazzdrop_core::Device> = state.devices.values().collect();
        live_devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        let devices_json = to_json_value(&live_devices)?;
        let active_transfers_json = to_json_value(&active_transfers)?;
        let mut active_web_sessions: Vec<&dazzdrop_core::WebSession> = state
            .web_sessions
            .values()
            .filter(|s| !s.session.state.is_terminal())
            .map(|s| &s.session)
            .collect();
        active_web_sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        let active_web_sessions_json = to_json_value(&active_web_sessions)?;

        let reg = state.events.subscribe(
            client_session_id,
            params.epoch.as_deref(),
            params.last_seq,
            now,
            |snapshot_seq| {
                json!({
                    "identity": identity_json,
                    "settings": settings_json,
                    "adapters": adapters_json,
                    "devices": devices_json,
                    "active_transfers": active_transfers_json,
                    "active_web_sessions": active_web_sessions_json,
                    "snapshot_seq": snapshot_seq,
                })
            },
        );

        Ok(json!({
            "subscription_id": reg.subscription_id,
            "epoch": reg.epoch,
            "baseline_seq": reg.baseline_seq,
        }))
    }

    async fn handle_events_unsubscribe(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            subscription_id: String,
        }
        let params: Params = parse_params(params)?;
        let mut state = self.state.lock().await;
        let _ = state.events.unsubscribe(&params.subscription_id);
        Ok(json!({ "unsubscribed": true }))
    }

    // -------------------------------------------------------------------------
    // 2.8 Runtime Instance & Client Attachment
    // -------------------------------------------------------------------------

    fn handle_runtime_info(&self) -> CoreResult<Value> {
        to_json_value(&self.runtime_info())
    }

    async fn handle_runtime_attach(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Deserialize)]
        struct Params {
            client_kind: ClientKind,
            claims_incoming_ui: bool,
        }
        let params: Params = parse_params(params)?;
        let (client_session_id, runtime) = self
            .attach_session(params.client_kind, params.claims_incoming_ui)
            .await?;
        Ok(json!({
            "client_session_id": client_session_id,
            "runtime": runtime,
        }))
    }

    async fn handle_runtime_detach(
        &self,
        caller_session_id: &str,
        params: Option<Value>,
    ) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            client_session_id: Option<String>,
        }
        let params: Params = parse_params(params)?;
        let target_session_id = params
            .client_session_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(caller_session_id);
        let _ = self.detach_session(target_session_id).await;
        Ok(json!({ "ok": true }))
    }

    async fn handle_runtime_shutdown(&self, params: Option<Value>) -> CoreResult<Value> {
        #[derive(Default, Deserialize)]
        struct Params {
            #[serde(default)]
            force: bool,
        }
        let params: Params = parse_params(params)?;

        if self.owner_kind != RuntimeOwnerKind::Daemon {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "runtime.shutdown is strictly limited to owner_kind=daemon (current owner_kind={})",
                    self.owner_kind
                ),
            ));
        }

        if !params.force {
            let active_transfers = self
                .store
                .list_transfers(None)
                .await?
                .into_iter()
                .filter(|tr| !tr.state.is_terminal())
                .count();
            let active_web_sessions = {
                let state = self.state.lock().await;
                state
                    .web_sessions
                    .values()
                    .filter(|s| !s.session.state.is_terminal())
                    .count()
            };

            if active_transfers > 0 || active_web_sessions > 0 {
                return Err(CoreError::new(
                    ErrorCode::InvalidStateTransition,
                    "cannot shut down daemon while active transfers or web sessions exist (pass force=true to override)",
                )
                .with_details(json!({
                    "active_transfers": active_transfers,
                    "active_web_sessions": active_web_sessions,
                })));
            }
        }

        let _ = self.begin_drain().await?;
        Ok(json!({ "shutting_down": true }))
    }

    // -------------------------------------------------------------------------
    // Shared internal transfer cleanup helpers
    // -------------------------------------------------------------------------

    /// Cancels all in-flight transfers (`offering | waiting_acceptance |
    /// transferring | verifying`) belonging to `protocol`, leaving `draft`s
    /// and terminal history untouched (`specs/protocol.md` §2.1–§2.2).
    async fn cancel_inflight_transfers_for_protocol(
        &self,
        state: &mut EngineMutableState,
        protocol: ProtocolKind,
        now: TimestampMs,
    ) -> CoreResult<()> {
        let transfers = self.store.list_transfers(None).await?;
        let default_receive_dir = state.settings.receive_directory.clone();

        for mut transfer in transfers {
            let is_inflight = matches!(
                transfer.state,
                TransferState::Offering
                    | TransferState::WaitingAcceptance
                    | TransferState::Transferring
                    | TransferState::Verifying
            );
            if !is_inflight || transfer.protocol != Some(protocol) {
                continue;
            }

            let prev = transfer.state;
            TransferState::transition_at(
                &mut transfer,
                TransferState::Cancelled,
                Some(ErrorCode::TransferCancelledLocal),
                now,
            )?;
            transfer.error_message = Some(format!(
                "cancelled because adapter '{protocol}' was disabled"
            ));
            self.store.save_transfer(&transfer).await?;
            state.transfer_owners.remove(&transfer.transfer_id);
            state
                .volatile_verification_codes
                .remove(&transfer.transfer_id);
            state.pending_incoming_offers.remove(&transfer.transfer_id);
            localsend_flow::remove_incoming_session_by_transfer_id(
                &mut state.localsend_incoming_sessions,
                &transfer.transfer_id,
            );
            quick_share_flow::remove_incoming_session_by_transfer_id(
                &mut state.quick_share_incoming_sessions,
                &transfer.transfer_id,
            );
            airdrop_flow::remove_incoming_session_by_transfer_id(
                &mut state.airdrop_incoming_sessions,
                &transfer.transfer_id,
            );
            if let Some(cancel_tx) = state.active_transfer_cancels.remove(&transfer.transfer_id) {
                let _ = cancel_tx.send(true);
            }
            cleanup_transfer_staging_dirs(
                &transfer.transfer_id,
                &default_receive_dir,
                transfer.receive_directory_applied.as_deref(),
            );
            state.events.broadcast(
                now,
                EventKind::TransferStateChanged,
                transfer_state_changed_payload(&transfer, Some(prev)),
            );
        }

        Ok(())
    }

    /// Aborts active `dazzdrop` transfers for a newly blocked `device_id`
    /// (`waiting_acceptance -> rejected`, `offering | transferring | verifying -> failed`
    /// with `TRUST_PEER_BLOCKED`, `specs/protocol.md` §2.4).
    async fn abort_transfers_for_blocked_peer(
        &self,
        state: &mut EngineMutableState,
        device_id: &str,
        now: TimestampMs,
    ) -> CoreResult<()> {
        let transfers = self.store.list_transfers(None).await?;
        let default_receive_dir = state.settings.receive_directory.clone();

        for mut transfer in transfers {
            if transfer.protocol != Some(ProtocolKind::Dazzdrop)
                || transfer.peer_device_id.as_deref() != Some(device_id)
            {
                continue;
            }

            let target_state = match transfer.state {
                TransferState::WaitingAcceptance => TransferState::Rejected,
                TransferState::Offering
                | TransferState::Transferring
                | TransferState::Verifying => TransferState::Failed,
                _ => continue,
            };

            let prev = transfer.state;
            TransferState::transition_at(
                &mut transfer,
                target_state,
                Some(ErrorCode::TrustPeerBlocked),
                now,
            )?;
            transfer.error_message = Some("peer device was blocked".to_string());
            self.store.save_transfer(&transfer).await?;
            state.transfer_owners.remove(&transfer.transfer_id);
            state
                .volatile_verification_codes
                .remove(&transfer.transfer_id);
            state.pending_incoming_offers.remove(&transfer.transfer_id);
            localsend_flow::remove_incoming_session_by_transfer_id(
                &mut state.localsend_incoming_sessions,
                &transfer.transfer_id,
            );
            quick_share_flow::remove_incoming_session_by_transfer_id(
                &mut state.quick_share_incoming_sessions,
                &transfer.transfer_id,
            );
            airdrop_flow::remove_incoming_session_by_transfer_id(
                &mut state.airdrop_incoming_sessions,
                &transfer.transfer_id,
            );
            if let Some(cancel_tx) = state.active_transfer_cancels.remove(&transfer.transfer_id) {
                let _ = cancel_tx.send(true);
            }
            cleanup_transfer_staging_dirs(
                &transfer.transfer_id,
                &default_receive_dir,
                transfer.receive_directory_applied.as_deref(),
            );
            state.events.broadcast(
                now,
                EventKind::TransferStateChanged,
                transfer_state_changed_payload(&transfer, Some(prev)),
            );
        }

        Ok(())
    }
}

// -----------------------------------------------------------------------------
// Validation & DTO helpers
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct DraftItemInput {
    kind: ItemKind,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    source_path: Option<String>,
    #[serde(default)]
    relative_path: Option<String>,
    #[serde(default)]
    inline_text: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    size_bytes: Option<u64>,
    #[serde(default)]
    is_clipboard_snapshot: bool,
    #[serde(default)]
    thumbnail: Option<dazzdrop_core::ItemThumbnail>,
}

fn build_draft_items(
    transfer_id: &str,
    inputs: &[DraftItemInput],
) -> CoreResult<Vec<TransferItem>> {
    let mut out = Vec::with_capacity(inputs.len());
    for input in inputs {
        let item_id = Uuid::new_v4().to_string();
        let item = match input.kind {
            ItemKind::File | ItemKind::Directory => {
                let src = input
                    .source_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!(
                                "source_path is required for '{}' transfer items",
                                input.kind
                            ),
                        )
                    })?;
                validate_canonical_absolute_path("source_path", src)?;

                let derived_name = input
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        Path::new(src)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_string)
                    })
                    .ok_or_else(|| {
                        CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!("unable to derive filename from source_path '{src}'"),
                        )
                    })?;

                let relative_path = match input.relative_path.as_deref() {
                    Some(rel) => Some(sanitize_relative_path(rel)?),
                    None => Some(sanitize_relative_path(&derived_name)?),
                };

                let size_bytes = match input.size_bytes {
                    Some(sz) => sz,
                    None if input.kind == ItemKind::File => std::fs::metadata(src)
                        .ok()
                        .filter(|m| m.is_file())
                        .map(|m| m.len())
                        .unwrap_or(0),
                    None => 0,
                };

                TransferItem {
                    item_id,
                    transfer_id: transfer_id.to_string(),
                    kind: input.kind,
                    name: derived_name,
                    relative_path,
                    mime_type: input.mime_type.clone(),
                    size_bytes,
                    transferred_bytes: 0,
                    sha256: None,
                    inline_text: None,
                    source_path: Some(src.to_string()),
                    final_path: None,
                    conflict_resolution: None,
                    is_clipboard_snapshot: input.is_clipboard_snapshot,
                    thumbnail: input.thumbnail.clone(),
                }
            }
            ItemKind::Text | ItemKind::Link => {
                let text = input
                    .inline_text
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!(
                                "inline_text is required and must be non-empty for '{}' items",
                                input.kind
                            ),
                        )
                    })?;

                let name = input
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(if input.kind == ItemKind::Link {
                        "link"
                    } else {
                        "text"
                    })
                    .to_string();

                TransferItem {
                    item_id,
                    transfer_id: transfer_id.to_string(),
                    kind: input.kind,
                    name,
                    relative_path: None,
                    mime_type: input.mime_type.clone().or_else(|| {
                        Some(if input.kind == ItemKind::Link {
                            "text/uri-list".to_string()
                        } else {
                            "text/plain".to_string()
                        })
                    }),
                    size_bytes: text.len() as u64,
                    transferred_bytes: 0,
                    sha256: None,
                    inline_text: Some(text.to_string()),
                    source_path: None,
                    final_path: None,
                    conflict_resolution: None,
                    is_clipboard_snapshot: input.is_clipboard_snapshot,
                    thumbnail: input.thumbnail.clone(),
                }
            }
        };
        out.push(item);
    }
    Ok(out)
}

fn transfer_with_items_json(transfer: &Transfer, items: &[TransferItem]) -> CoreResult<Value> {
    let mut val = to_json_value(transfer)?;
    if let Value::Object(ref mut map) = val {
        map.insert("items".to_string(), to_json_value(items)?);
    }
    Ok(val)
}

fn ensure_not_shutting_down(state: &EngineMutableState) -> CoreResult<()> {
    if state.shutting_down {
        return Err(CoreError::new(
            ErrorCode::RuntimeOwnerShuttingDown,
            "runtime owner is shutting down",
        ));
    }
    Ok(())
}

fn ensure_dazzdrop_device_id(device_id: &str) -> CoreResult<()> {
    if device_id.starts_with("localsend:")
        || device_id.starts_with("quick_share:")
        || device_id.starts_with("airdrop:")
    {
        return Err(CoreError::new(
            ErrorCode::AdapterCapabilityUnsupported,
            format!(
                "trust and pairing operations are strictly scoped to dazzdrop (got '{device_id}')"
            ),
        ));
    }
    Ok(())
}

fn validate_canonical_absolute_path(field_name: &str, raw: &str) -> CoreResult<()> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!("{field_name} must be a non-empty canonical absolute path"),
        ));
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!(
                "{field_name} must be a canonical absolute path (relative path '{raw}' rejected)"
            ),
        ));
    }
    for component in path.components() {
        if matches!(component, Component::ParentDir | Component::CurDir) {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("{field_name} must be canonical and must not contain '.' or '..'"),
            ));
        }
    }
    Ok(())
}

fn validate_writable_directory(dir: &Path) -> CoreResult<()> {
    let staging = StagingPaths::new(dir)?;
    staging.ensure_receive_directory_writable()?;
    Ok(())
}

fn parse_params<T: DeserializeOwned>(params: Option<Value>) -> CoreResult<T> {
    let value = params.unwrap_or_else(|| json!({}));
    serde_json::from_value(value).map_err(|err| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid control request params: {err}"),
        )
    })
}

fn to_json_value<T: serde::Serialize + ?Sized>(value: &T) -> CoreResult<Value> {
    serde_json::to_value(value).map_err(|err| {
        CoreError::new(
            ErrorCode::InternalError,
            format!("failed to serialize control response payload: {err}"),
        )
    })
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}
