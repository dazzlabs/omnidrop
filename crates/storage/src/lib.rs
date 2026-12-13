//! OmniDrop storage crate: OS credential store contract, persistent state
//! store abstraction, single-instance `runtime.lock`, and same-volume atomic
//! staging path layout (`docs/architecture.md` §6.3–§6.4).

pub mod credentials;
pub mod lock;
pub mod staging;
pub mod store;

pub use credentials::{CredentialStore, MemoryCredentialStore, CREDENTIAL_NAMESPACE};
pub use lock::{MemoryRuntimeLock, RuntimeLock, RuntimeLockOwner};
pub use staging::{StagingPaths, STAGING_DIR_NAME};
pub use store::{validate_trust_record_scope, MemoryStateStore, StateStore};

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

    use omnidrop_core::{
        DeviceKind, ErrorCode, ProtocolKind, RuntimeOwnerKind, Transfer, TransferDirection,
        TransferState, TrustLevel, TrustRecord,
    };

    use super::*;

    /// Minimal zero-dependency executor for running immediately-ready async
    /// unit tests without pulling an async runtime into `omnidrop-storage`.
    fn block_on<F: Future>(future: F) -> F::Output {
        fn raw_waker() -> RawWaker {
            fn no_op(_: *const ()) {}
            fn clone(_: *const ()) -> RawWaker {
                raw_waker()
            }
            static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, no_op, no_op, no_op);
            RawWaker::new(std::ptr::null(), &VTABLE)
        }
        let waker = unsafe { Waker::from_raw(raw_waker()) };
        let mut cx = Context::from_waker(&waker);
        let mut pinned = Pin::from(Box::new(future));
        match pinned.as_mut().poll(&mut cx) {
            Poll::Ready(out) => out,
            Poll::Pending => panic!("in-memory storage future unexpectedly returned Pending"),
        }
    }

    #[test]
    fn memory_credential_store_crud_and_debug_redaction() {
        let store = MemoryCredentialStore::new();
        assert_eq!(store.namespace(), CREDENTIAL_NAMESPACE);
        assert_eq!(store.namespace(), "io.dazzlabs.omnidrop");

        block_on(async {
            assert_eq!(store.get_secret("identity/ed25519").await.unwrap(), None);

            store
                .set_secret("identity/ed25519", "super-secret-private-key")
                .await
                .unwrap();

            // Debug output must NEVER contain the secret value or key contents.
            let debug_repr = format!("{store:?}");
            assert!(!debug_repr.contains("super-secret-private-key"));
            assert!(debug_repr.contains("io.dazzlabs.omnidrop"));

            assert_eq!(
                store.get_secret("identity/ed25519").await.unwrap(),
                Some("super-secret-private-key".to_string())
            );

            assert!(store.delete_secret("identity/ed25519").await.unwrap());
            assert!(!store.delete_secret("identity/ed25519").await.unwrap());
            assert_eq!(store.get_secret("identity/ed25519").await.unwrap(), None);

            // Reject blank key or empty secret.
            assert_eq!(
                store.set_secret("   ", "val").await.unwrap_err().code,
                ErrorCode::InvalidArgument
            );
            assert_eq!(
                store
                    .set_secret("pin/localsend", "")
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::InvalidArgument
            );
        });
    }

    #[test]
    fn staging_paths_enforce_same_volume_layout_and_path_confinement() {
        assert_eq!(
            StagingPaths::new("relative/downloads").unwrap_err().code,
            ErrorCode::InvalidArgument
        );

        let root = if cfg!(windows) {
            PathBuf::from(r"C:\Users\alice\Downloads")
        } else {
            PathBuf::from("/Users/alice/Downloads")
        };

        let staging = StagingPaths::new(&root).unwrap();
        assert_eq!(staging.staging_root(), root.join(".omnidrop-staging"));
        assert_eq!(
            staging.transfer_dir("tr-123").unwrap(),
            root.join(".omnidrop-staging").join("tr-123")
        );
        assert_eq!(
            staging.item_part_path("tr-123", "item-1").unwrap(),
            root.join(".omnidrop-staging")
                .join("tr-123")
                .join("item-1.part")
        );
        assert_eq!(
            staging
                .resolve_target_path("photos/vacation/img.jpg")
                .unwrap(),
            root.join("photos").join("vacation").join("img.jpg")
        );

        // Reject traversal in transfer_id, item_id, and relative paths.
        assert_eq!(
            staging.transfer_dir("../escape").unwrap_err().code,
            ErrorCode::PathTraversalRejected
        );
        assert_eq!(
            staging.item_part_path("tr-1", "a/b").unwrap_err().code,
            ErrorCode::PathTraversalRejected
        );
        assert_eq!(
            staging
                .resolve_target_path("../secret.txt")
                .unwrap_err()
                .code,
            ErrorCode::PathTraversalRejected
        );
    }

    #[test]
    fn runtime_lock_enforces_exclusive_ownership_and_epoch_release() {
        let lock = MemoryRuntimeLock::new();
        assert_eq!(lock.current_owner().unwrap(), None);
        assert_eq!(
            lock.ensure_owned_by(1).unwrap_err().code,
            ErrorCode::RuntimeLockBusy
        );

        let owner = RuntimeLockOwner {
            owner_kind: RuntimeOwnerKind::Daemon,
            pid: 1001,
            epoch: 1,
            acquired_at: 1_700_000_000_000,
        };
        lock.acquire(owner.clone()).unwrap();
        assert_eq!(lock.current_owner().unwrap(), Some(owner));
        assert!(lock.ensure_owned_by(1).is_ok());
        assert_eq!(
            lock.ensure_owned_by(2).unwrap_err().code,
            ErrorCode::RuntimeLockBusy
        );

        // Second concurrent acquire fails with RUNTIME_LOCK_BUSY.
        let rival = RuntimeLockOwner {
            owner_kind: RuntimeOwnerKind::CliEphemeral,
            pid: 2002,
            epoch: 2,
            acquired_at: 1_700_000_000_100,
        };
        assert_eq!(
            lock.acquire(rival).unwrap_err().code,
            ErrorCode::RuntimeLockBusy
        );

        // Wrong epoch cannot release.
        assert_eq!(
            lock.release(99).unwrap_err().code,
            ErrorCode::StaleOperationRejected
        );

        // Correct epoch releases cleanly.
        lock.release(1).unwrap();
        assert_eq!(lock.current_owner().unwrap(), None);
    }

    #[test]
    fn state_store_enforces_omnidrop_only_trust_and_monotonic_epoch() {
        let store = MemoryStateStore::new();
        block_on(async {
            assert_eq!(store.next_runtime_epoch().await.unwrap(), 1);
            assert_eq!(store.next_runtime_epoch().await.unwrap(), 2);

            let trust = TrustRecord {
                device_id: "dev-peer".into(),
                display_name_snapshot: "Peer".into(),
                device_kind: DeviceKind::Mobile,
                pinned_public_key: Some("ed25519:abc".into()),
                key_fingerprint: Some("ABCD-1234".into()),
                trust_level: TrustLevel::Trusted,
                paired_via: Some("qr_code".into()),
                paired_at: Some(100),
                created_at: 100,
                updated_at: 100,
                last_verified_at: Some(100),
            };

            // Reject non-omnidrop protocols.
            for third_party in [
                ProtocolKind::Localsend,
                ProtocolKind::QuickShare,
                ProtocolKind::Airdrop,
            ] {
                assert_eq!(
                    store
                        .upsert_trust_record(third_party, &trust)
                        .await
                        .unwrap_err()
                        .code,
                    ErrorCode::AdapterCapabilityUnsupported
                );
            }

            // Reject web_guest even under omnidrop.
            let mut guest_trust = trust.clone();
            guest_trust.device_kind = DeviceKind::WebGuest;
            assert_eq!(
                store
                    .upsert_trust_record(ProtocolKind::Omnidrop, &guest_trust)
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::InvalidArgument
            );

            // Accept omnidrop desktop/mobile.
            store
                .upsert_trust_record(ProtocolKind::Omnidrop, &trust)
                .await
                .unwrap();
            assert_eq!(
                store
                    .list_trust_records(Some(TrustLevel::Trusted))
                    .await
                    .unwrap(),
                vec![trust]
            );

            // Volatile verification_code stripped on save_transfer; non-terminal delete rejected.
            let active_transfer = Transfer {
                transfer_id: "tr-active".into(),
                direction: TransferDirection::Incoming,
                state: TransferState::WaitingAcceptance,
                protocol: Some(ProtocolKind::QuickShare),
                target_protocol: None,
                peer_device_id: Some("peer-1".into()),
                peer_display_name: Some("Phone".into()),
                channel: Some(omnidrop_core::ChannelKind::ProximityDirect),
                verification_code: Some("4821".into()),
                web_session_id: None,
                conflict_policy_applied: None,
                receive_directory_applied: None,
                item_count: 1,
                total_bytes: 128,
                transferred_bytes: 0,
                error_code: None,
                error_message: None,
                expires_at: None,
                created_at: 1000,
                started_at: None,
                finished_at: None,
            };
            store.save_transfer(&active_transfer).await.unwrap();
            let loaded = store.get_transfer("tr-active").await.unwrap().unwrap();
            assert_eq!(loaded.verification_code, None);
            assert_eq!(
                store
                    .delete_transfer_history("tr-active")
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::InvalidStateTransition
            );
        });
    }
}
