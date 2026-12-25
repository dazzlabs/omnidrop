//! DazzDrop storage crate: OS credential store contract, SQLite WAL persistent
//! state store, per-user private data directory layout, single-instance OS
//! advisory `runtime.lock`, and same-volume atomic staging pipeline
//! (`docs/architecture.md` §6.2–§6.4).

pub mod credentials;
pub mod lock;
pub mod paths;
pub mod sqlite;
pub mod staging;
pub mod store;

pub use credentials::{
    CredentialStore, MemoryCredentialStore, PrivateFileCredentialStore, CREDENTIAL_NAMESPACE,
};
pub use lock::{
    inspect_lock, FileRuntimeLock, FileRuntimeLockGuard, LockHandle, LockMetadata,
    MemoryRuntimeLock, RuntimeLock, RuntimeLockOwner,
};
pub use paths::{
    generate_random_token_hex, write_private_file, DataDirLayout, CREDENTIALS_FILE_NAME,
    DAZZDROP_DATA_DIR_ENV, IPC_DESCRIPTOR_FILE_NAME, IPC_SOCKET_FILE_NAME, IPC_TOKEN_FILE_NAME,
    IPC_WINDOWS_PIPE_NAME, RUNTIME_LOCK_FILE_NAME,
};
pub use sqlite::{SqliteStateStore, CURRENT_SCHEMA_VERSION};
pub use staging::{
    commit_atomic, commit_atomic_with_resolution, CommittedFile, StagingPaths,
    DEFAULT_RESUME_TTL_MS, STAGING_DIR_NAME,
};
pub use store::{
    validate_trust_record, validate_trust_record_scope, MemoryStateStore, RecoveryReport,
    StateStore, WebSessionAuditRecord, DB_FILE_NAME,
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;
    use std::future::Future;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

    use dazzdrop_core::{
        AutoAcceptPolicy, ChannelKind, ConflictPolicy, ConflictResolution, DeviceKind, ErrorCode,
        ItemKind, LocalIdentity, ProtocolAdapterConfig, ProtocolKind, ReceiveSettings,
        RuntimeOwnerKind, Transfer, TransferDirection, TransferItem, TransferState, TrustLevel,
        TrustRecord, WebSession, WebSessionMode, WebSessionState,
    };
    use tempfile::tempdir;

    use super::*;

    /// Minimal zero-dependency executor for running immediately-ready async
    /// unit tests without pulling an async runtime into `dazzdrop-storage`.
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
            Poll::Pending => panic!("storage future unexpectedly returned Pending"),
        }
    }

    fn sample_transfer(id: &str, state: TransferState, created_at: u64) -> Transfer {
        Transfer {
            transfer_id: id.into(),
            direction: TransferDirection::Incoming,
            state,
            protocol: Some(ProtocolKind::Dazzdrop),
            target_protocol: None,
            peer_device_id: Some("peer-1".into()),
            peer_display_name: Some("Alice MacBook".into()),
            channel: Some(ChannelKind::LanDirect),
            verification_code: Some("9182".into()),
            web_session_id: None,
            conflict_policy_applied: Some(ConflictPolicy::AutoRename),
            receive_directory_applied: Some("/tmp/downloads".into()),
            item_count: 1,
            total_bytes: 1024,
            transferred_bytes: if state == TransferState::Completed {
                1024
            } else {
                256
            },
            error_code: match state {
                TransferState::Failed => Some(ErrorCode::StorageIoError),
                TransferState::Cancelled => Some(ErrorCode::TransferCancelledLocal),
                TransferState::Rejected => Some(ErrorCode::TransferRejectedByUser),
                TransferState::Expired => Some(ErrorCode::TimeoutOfferExpired),
                _ => None,
            },
            error_message: None,
            expires_at: Some(created_at + 60_000),
            created_at,
            started_at: Some(created_at + 100),
            finished_at: if state.is_terminal() {
                Some(created_at + 500)
            } else {
                None
            },
        }
    }

    fn sample_item(item_id: &str, transfer_id: &str, final_path: Option<&str>) -> TransferItem {
        TransferItem {
            item_id: item_id.into(),
            transfer_id: transfer_id.into(),
            kind: ItemKind::File,
            name: "photo.jpg".into(),
            relative_path: Some("vacation/photo.jpg".into()),
            mime_type: Some("image/jpeg".into()),
            size_bytes: 1024,
            transferred_bytes: 1024,
            sha256: Some("deadbeef".into()),
            inline_text: None,
            source_path: Some("/Users/alice/photo.jpg".into()),
            final_path: final_path.map(str::to_string),
            conflict_resolution: final_path.map(|_| ConflictResolution::None),
            is_clipboard_snapshot: false,
            thumbnail: None,
        }
    }

    #[test]
    fn memory_credential_store_crud_and_debug_redaction() {
        let store = MemoryCredentialStore::new();
        assert_eq!(store.namespace(), CREDENTIAL_NAMESPACE);
        assert_eq!(store.namespace(), "io.dazzlabs.dazzdrop");

        block_on(async {
            assert_eq!(store.get_secret("identity/ed25519").await.unwrap(), None);

            store
                .set_secret("identity/ed25519", "super-secret-private-key")
                .await
                .unwrap();

            // Debug output must NEVER contain the secret value or key contents.
            let debug_repr = format!("{store:?}");
            assert!(!debug_repr.contains("super-secret-private-key"));
            assert!(debug_repr.contains("io.dazzlabs.dazzdrop"));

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
    fn private_file_credential_store_roundtrip_permissions_and_redaction() {
        let tmp = tempdir().unwrap();
        let layout = DataDirLayout::new(tmp.path()).unwrap();
        let store = PrivateFileCredentialStore::in_data_dir(&layout);

        assert_eq!(store.namespace(), CREDENTIAL_NAMESPACE);

        block_on(async {
            assert_eq!(store.get_secret("identity/ed25519").await.unwrap(), None);
            store
                .set_secret("identity/ed25519", "ed25519-priv-secret-material")
                .await
                .unwrap();
            store
                .set_secret("pin/localsend", "pin-secret-8472")
                .await
                .unwrap();

            // Debug output must NEVER contain secret values or secret keys.
            let debug_repr = format!("{store:?}");
            assert!(!debug_repr.contains("ed25519-priv-secret-material"));
            assert!(!debug_repr.contains("pin-secret-8472"));
            assert!(!debug_repr.contains("identity/ed25519"));
            assert!(debug_repr.contains("io.dazzlabs.dazzdrop"));
            assert!(debug_repr.contains("<redacted>"));

            // Verify 0600 permissions on Unix.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(store.vault_path())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o600);
            }

            // Reopen from disk via fresh instance to verify persistence.
            let reopened = PrivateFileCredentialStore::in_data_dir(&layout);
            assert_eq!(
                reopened.get_secret("identity/ed25519").await.unwrap(),
                Some("ed25519-priv-secret-material".to_string())
            );
            assert_eq!(
                reopened.get_secret("pin/localsend").await.unwrap(),
                Some("pin-secret-8472".to_string())
            );

            assert!(reopened.delete_secret("pin/localsend").await.unwrap());
            assert!(!reopened.delete_secret("pin/localsend").await.unwrap());
            assert_eq!(reopened.get_secret("pin/localsend").await.unwrap(), None);

            // Validation errors.
            assert_eq!(
                reopened.set_secret(" ", "secret").await.unwrap_err().code,
                ErrorCode::InvalidArgument
            );
            assert_eq!(
                reopened.set_secret("key", "").await.unwrap_err().code,
                ErrorCode::InvalidArgument
            );
        });
    }

    #[test]
    fn data_dir_layout_paths_permissions_and_random_token() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("dazzdrop-data");
        let layout = DataDirLayout::resolve(Some(&data_dir)).unwrap();

        assert_eq!(layout.data_dir(), data_dir.as_path());
        assert_eq!(layout.db_path(), data_dir.join("db.sqlite3"));
        assert_eq!(layout.lock_path(), data_dir.join("runtime.lock"));
        assert_eq!(layout.ipc_token_path(), data_dir.join("ipc.token"));
        assert_eq!(layout.ipc_descriptor_path(), data_dir.join("runtime.json"));
        #[cfg(not(windows))]
        assert_eq!(layout.ipc_socket_path(), data_dir.join("runtime.sock"));
        #[cfg(windows)]
        assert!(
            layout
                .ipc_socket_path()
                .to_string_lossy()
                .starts_with(r"\\.\pipe\dazzdrop-ipc-"),
            "unexpected Windows IPC pipe path: {}",
            layout.ipc_socket_path().display()
        );

        layout.ensure_private_dir().unwrap();
        let token = generate_random_token_hex();
        let token2 = generate_random_token_hex();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_ne!(token, token2);

        layout
            .write_private_file(layout.ipc_token_path(), token.as_bytes())
            .unwrap();
        assert_eq!(fs::read_to_string(layout.ipc_token_path()).unwrap(), token);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(layout.data_dir())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            let file_mode = fs::metadata(layout.ipc_token_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600);
        }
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
        assert_eq!(staging.staging_root(), root.join(".dazzdrop-staging"));
        assert_eq!(
            staging.transfer_dir("tr-123").unwrap(),
            root.join(".dazzdrop-staging").join("tr-123")
        );
        assert_eq!(
            staging.item_part_path("tr-123", "item-1").unwrap(),
            root.join(".dazzdrop-staging")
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
    fn staging_commit_atomic_conflict_policies_and_gc() {
        let tmp = tempdir().unwrap();
        let recv_dir = tmp.path().join("receive");
        fs::create_dir_all(&recv_dir).unwrap();
        let staging = StagingPaths::new(&recv_dir).unwrap();

        // 1. Prepare part file and verify Unix permissions.
        let part1 = staging.prepare_part_file("tr-1", "item-1").unwrap();
        fs::write(&part1, b"hello world v1").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let tr_dir_mode = fs::metadata(staging.transfer_dir("tr-1").unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(tr_dir_mode, 0o700);
            let part_mode = fs::metadata(&part1).unwrap().permissions().mode() & 0o777;
            assert_eq!(part_mode, 0o600);
        }

        // 2. First commit into nested directory succeeds cleanly.
        let committed1 = StagingPaths::commit_atomic(
            &part1,
            &recv_dir,
            "docs/report.txt",
            ConflictPolicy::AutoRename,
        )
        .unwrap();
        assert_eq!(committed1, recv_dir.join("docs").join("report.txt"));
        assert_eq!(fs::read(&committed1).unwrap(), b"hello world v1");
        assert!(!part1.exists());

        // 3. AutoRename conflict creates `report (1).txt`, preserving original.
        let part2 = staging.prepare_part_file("tr-2", "item-1").unwrap();
        fs::write(&part2, b"hello world v2").unwrap();
        let res2 = StagingPaths::commit_atomic_with_resolution(
            &part2,
            &recv_dir,
            "docs/report.txt",
            ConflictPolicy::AutoRename,
        )
        .unwrap();
        assert_eq!(
            res2.final_path,
            recv_dir.join("docs").join("report (1).txt")
        );
        assert_eq!(res2.resolution, ConflictResolution::Renamed);
        assert_eq!(fs::read(&committed1).unwrap(), b"hello world v1");
        assert_eq!(fs::read(&res2.final_path).unwrap(), b"hello world v2");

        // 4. Overwrite conflict atomically replaces existing file.
        let part3 = staging.prepare_part_file("tr-3", "item-1").unwrap();
        fs::write(&part3, b"hello world v3 overwritten").unwrap();
        let res3 = StagingPaths::commit_atomic_with_resolution(
            &part3,
            &recv_dir,
            "docs/report.txt",
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(res3.final_path, recv_dir.join("docs").join("report.txt"));
        assert_eq!(res3.resolution, ConflictResolution::Overwritten);
        assert_eq!(
            fs::read(&committed1).unwrap(),
            b"hello world v3 overwritten"
        );

        // 5. Skip conflict returns StorageConflictSkipped, keeps existing file, and discards part file.
        let part4 = staging.prepare_part_file("tr-4", "item-1").unwrap();
        fs::write(&part4, b"should be discarded").unwrap();
        let skip_err =
            StagingPaths::commit_atomic(&part4, &recv_dir, "docs/report.txt", ConflictPolicy::Skip)
                .unwrap_err();
        assert_eq!(skip_err.code, ErrorCode::StorageConflictSkipped);
        assert!(!part4.exists());
        assert_eq!(
            fs::read(&committed1).unwrap(),
            b"hello world v3 overwritten"
        );

        // 6. Orphan staging GC removes stale transfer dirs, keeps active ones, and NEVER touches committed files.
        let active_part = staging.prepare_part_file("tr-active", "item-a").unwrap();
        fs::write(&active_part, b"in-flight").unwrap();
        let orphan_part = staging.prepare_part_file("tr-orphan", "item-o").unwrap();
        fs::write(&orphan_part, b"crashed-orphan").unwrap();

        let mut active_ids = HashSet::new();
        active_ids.insert("tr-active".to_string());

        let removed = staging.gc_orphan_staging(&active_ids).unwrap();
        // tr-1, tr-2, tr-3, tr-4, tr-orphan => 5 removed; tr-active preserved.
        assert_eq!(removed, 5);
        assert!(active_part.exists());
        assert!(!staging.transfer_dir("tr-orphan").unwrap().exists());
        assert!(committed1.exists());
        assert!(res2.final_path.exists());

        // Cleanup active transfer staging explicitly.
        assert!(staging.cleanup_transfer_staging("tr-active").unwrap());
        assert!(!staging.cleanup_transfer_staging("tr-active").unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn staging_commit_rejects_symlinks_inside_receive_dir() {
        use std::os::unix::fs::symlink;

        let tmp = tempdir().unwrap();
        let recv_dir = tmp.path().join("receive");
        let outside_dir = tmp.path().join("outside");
        fs::create_dir_all(&recv_dir).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();

        let staging = StagingPaths::new(&recv_dir).unwrap();

        // Case A: intermediate directory is a symlink escaping receive_dir.
        symlink(&outside_dir, recv_dir.join("escape")).unwrap();
        let part_a = staging.prepare_part_file("tr-sym-a", "item-1").unwrap();
        fs::write(&part_a, b"malicious").unwrap();
        let err_a = StagingPaths::commit_atomic(
            &part_a,
            &recv_dir,
            "escape/pwned.txt",
            ConflictPolicy::Overwrite,
        )
        .unwrap_err();
        assert_eq!(err_a.code, ErrorCode::PathSymlinkRejected);
        assert!(!outside_dir.join("pwned.txt").exists());

        // Case B: target file itself is a symlink pointing outside receive_dir.
        let outside_file = outside_dir.join("victim.txt");
        fs::write(&outside_file, b"original-victim").unwrap();
        symlink(&outside_file, recv_dir.join("link.txt")).unwrap();
        let part_b = staging.prepare_part_file("tr-sym-b", "item-1").unwrap();
        fs::write(&part_b, b"overwrite-attempt").unwrap();
        let err_b =
            StagingPaths::commit_atomic(&part_b, &recv_dir, "link.txt", ConflictPolicy::Overwrite)
                .unwrap_err();
        assert_eq!(err_b.code, ErrorCode::PathSymlinkRejected);
        assert_eq!(fs::read(&outside_file).unwrap(), b"original-victim");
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
    fn file_runtime_lock_exclusive_acquisition_inspect_and_reacquire() {
        let tmp = tempdir().unwrap();
        let layout = DataDirLayout::new(tmp.path()).unwrap();
        let lock = FileRuntimeLock::new(layout.lock_path());

        assert_eq!(inspect_lock(layout.lock_path()).unwrap(), None);

        let meta1 = LockMetadata {
            owner_kind: RuntimeOwnerKind::Daemon,
            pid: std::process::id(),
            epoch: 1,
            started_at: 1_700_000_000_000,
            ipc_endpoint: layout.ipc_socket_path().display().to_string(),
        };

        let mut handle: LockHandle = lock.try_acquire(meta1.clone()).unwrap();
        assert_eq!(handle.metadata(), &meta1);

        // Verify 0600 permissions on runtime.lock on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(layout.lock_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        // inspect_lock reads active metadata non-destructively without stealing the lock.
        assert_eq!(
            inspect_lock(layout.lock_path()).unwrap(),
            Some(meta1.clone())
        );

        // Concurrent acquisition on the same lock path MUST fail with RuntimeLockBusy.
        let rival_lock = FileRuntimeLock::new(layout.lock_path());
        let rival_meta = LockMetadata {
            owner_kind: RuntimeOwnerKind::CliEphemeral,
            pid: std::process::id(),
            epoch: 2,
            started_at: 1_700_000_000_100,
            ipc_endpoint: "/tmp/rival.sock".into(),
        };
        let busy_err = rival_lock.try_acquire(rival_meta.clone()).unwrap_err();
        assert_eq!(busy_err.code, ErrorCode::RuntimeLockBusy);

        // Updating metadata while holding lock is visible to inspect_lock.
        let mut updated = meta1;
        updated.epoch = 42;
        handle.update_metadata(updated.clone()).unwrap();
        assert_eq!(inspect_lock(layout.lock_path()).unwrap(), Some(updated));

        // Dropping handle releases OS lock cleanly; inspect_lock returns None and rival acquires.
        drop(handle);
        assert_eq!(inspect_lock(layout.lock_path()).unwrap(), None);

        let handle2 = rival_lock.try_acquire(rival_meta.clone()).unwrap();
        assert_eq!(inspect_lock(layout.lock_path()).unwrap(), Some(rival_meta));
        handle2.release().unwrap();
        assert_eq!(inspect_lock(layout.lock_path()).unwrap(), None);

        // Stale metadata left in an unlocked runtime.lock (e.g., after crash) is ignored.
        fs::write(
            layout.lock_path(),
            r#"{"owner_kind":"desktop","pid":99999,"epoch":7,"started_at":1,"ipc_endpoint":"/stale"}"#,
        )
        .unwrap();
        assert_eq!(inspect_lock(layout.lock_path()).unwrap(), None);
    }

    #[test]
    fn db_file_name_is_canonical_sqlite3() {
        assert_eq!(DB_FILE_NAME, "db.sqlite3");
        assert_eq!(store::DB_FILE_NAME, "db.sqlite3");
    }

    #[test]
    fn state_store_enforces_dazzdrop_only_trust_and_monotonic_epoch() {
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
                last_lan_endpoints: Vec::new(),
            };

            // Reject non-dazzdrop protocols.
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

            // Reject web_guest even under dazzdrop.
            let mut guest_trust = trust.clone();
            guest_trust.device_kind = DeviceKind::WebGuest;
            assert_eq!(
                store
                    .upsert_trust_record(ProtocolKind::Dazzdrop, &guest_trust)
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::InvalidArgument
            );

            // Accept dazzdrop desktop/mobile.
            store
                .upsert_trust_record(ProtocolKind::Dazzdrop, &trust)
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
                channel: Some(ChannelKind::ProximityDirect),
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

    #[test]
    fn sqlite_state_store_wal_persistence_across_reopen() {
        let tmp = tempdir().unwrap();
        let layout = DataDirLayout::new(tmp.path()).unwrap();

        let identity = LocalIdentity {
            device_id: "dev-local-1".into(),
            display_name: "Studio Mac".into(),
            device_kind: DeviceKind::Desktop,
            public_key: "ed25519:pubkey-hex".into(),
            key_fingerprint: "1122-3344-5566".into(),
            private_key_ref: "identity/ed25519".into(),
            runtime_epoch: "1".into(),
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_000_500,
        };

        let mut settings =
            ReceiveSettings::with_defaults("/Users/alice/Downloads", 1_700_000_001_000);
        settings.auto_accept_policy = AutoAcceptPolicy::TrustedOnly;
        settings.conflict_policy = ConflictPolicy::Overwrite;
        settings.max_auto_accept_bytes = Some(50 * 1024 * 1024);
        settings.protocol_configs = vec![
            ProtocolAdapterConfig::default_for(ProtocolKind::Dazzdrop),
            ProtocolAdapterConfig {
                protocol: ProtocolKind::QuickShare,
                enabled: false,
                require_pin: false,
                pin_configured: false,
            },
            ProtocolAdapterConfig::default_for(ProtocolKind::Airdrop),
            ProtocolAdapterConfig {
                protocol: ProtocolKind::Localsend,
                enabled: true,
                require_pin: true,
                pin_configured: true,
            },
        ];

        let trusted = TrustRecord {
            device_id: "dev-peer-trusted".into(),
            display_name_snapshot: "Bob iPhone".into(),
            device_kind: DeviceKind::Mobile,
            pinned_public_key: Some("ed25519:bob-pub".into()),
            key_fingerprint: Some("BOB1-2345".into()),
            trust_level: TrustLevel::Trusted,
            paired_via: Some("qr_code".into()),
            paired_at: Some(1_700_000_002_000),
            created_at: 1_700_000_002_000,
            updated_at: 1_700_000_002_500,
            last_verified_at: Some(1_700_000_002_500),
            last_lan_endpoints: vec!["192.168.1.42:49200".into()],
        };
        let blocked = TrustRecord {
            device_id: "dev-peer-blocked".into(),
            display_name_snapshot: "Unknown Laptop".into(),
            device_kind: DeviceKind::Desktop,
            pinned_public_key: None,
            key_fingerprint: None,
            trust_level: TrustLevel::Blocked,
            paired_via: None,
            paired_at: None,
            created_at: 1_700_000_003_000,
            updated_at: 1_700_000_003_000,
            last_verified_at: None,
            last_lan_endpoints: Vec::new(),
        };

        let tr_completed = sample_transfer("tr-1", TransferState::Completed, 1000);
        let tr_active = sample_transfer("tr-2", TransferState::Transferring, 2000);
        let item_1 = sample_item("item-1", "tr-1", Some("/Users/alice/Downloads/photo.jpg"));
        let item_2 = sample_item("item-2", "tr-2", None);

        let web_session = WebSession {
            session_id: "ws-1".into(),
            mode: WebSessionMode::ReceiveFromWeb,
            state: WebSessionState::Active,
            channel: ChannelKind::WebLocal,
            access_url: "http://192.168.1.10:8080/s/secret".into(),
            qr_payload: "dazzdrop://web#secret-fragment".into(),
            pairing_code: "123456".into(),
            session_secret_ref: "mem/ws-1".into(),
            paired_guest_id: None,
            paired_guest_label: None,
            preset_transfer_id: None,
            max_transfers: Some(3),
            created_at: 1_700_000_004_000,
            expires_at: 1_700_000_304_000,
            closed_at: None,
        };
        let audit = WebSessionAuditRecord::from_session(&web_session);

        // First open: write everything and verify WAL mode + permissions.
        {
            let store = SqliteStateStore::open_in_data_dir(&layout).unwrap();
            assert_eq!(store.journal_mode().unwrap().to_lowercase(), "wal");
            assert_eq!(store.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(layout.db_path()).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600);
            }

            block_on(async {
                store.save_identity(&identity).await.unwrap();
                store.save_settings(&settings).await.unwrap();

                // Reject non-dazzdrop trust records and trusted without pinned_public_key.
                assert_eq!(
                    store
                        .upsert_trust_record(ProtocolKind::Localsend, &trusted)
                        .await
                        .unwrap_err()
                        .code,
                    ErrorCode::AdapterCapabilityUnsupported
                );
                let mut invalid_trusted = trusted.clone();
                invalid_trusted.pinned_public_key = None;
                assert_eq!(
                    store
                        .upsert_trust_record(ProtocolKind::Dazzdrop, &invalid_trusted)
                        .await
                        .unwrap_err()
                        .code,
                    ErrorCode::InvalidArgument
                );

                store
                    .upsert_trust_record(ProtocolKind::Dazzdrop, &trusted)
                    .await
                    .unwrap();
                store
                    .upsert_trust_record(ProtocolKind::Dazzdrop, &blocked)
                    .await
                    .unwrap();

                store.save_transfer(&tr_completed).await.unwrap();
                store
                    .save_transfer_items("tr-1", std::slice::from_ref(&item_1))
                    .await
                    .unwrap();
                store
                    .save_transfer_with_items(&tr_active, std::slice::from_ref(&item_2))
                    .unwrap();

                // Updating transfer metadata MUST NOT cascade-delete its items!
                let mut updated_active = tr_active.clone();
                updated_active.transferred_bytes = 512;
                store.save_transfer(&updated_active).await.unwrap();
                assert_eq!(store.list_transfer_items("tr-2").await.unwrap().len(), 1);

                store.save_web_session_audit(&audit).await.unwrap();
            });
            store.checkpoint_wal().unwrap();
        }

        // Reopen from disk and verify every entity persisted accurately.
        {
            let store = SqliteStateStore::open_in_data_dir(&layout).unwrap();
            block_on(async {
                assert_eq!(store.load_identity().await.unwrap(), Some(identity));
                assert_eq!(store.load_settings().await.unwrap(), Some(settings));
                assert_eq!(
                    store.get_trust_record("dev-peer-trusted").await.unwrap(),
                    Some(trusted.clone())
                );
                assert_eq!(
                    store
                        .list_trust_records(Some(TrustLevel::Blocked))
                        .await
                        .unwrap(),
                    vec![blocked.clone()]
                );

                let listed = store.list_transfers(Some(1)).await.unwrap();
                assert_eq!(listed.len(), 1);
                assert_eq!(listed[0].transfer_id, "tr-2");
                assert_eq!(listed[0].transferred_bytes, 512);
                // Volatile verification_code is never persisted.
                assert_eq!(listed[0].verification_code, None);

                assert_eq!(
                    store.list_transfer_items("tr-1").await.unwrap(),
                    vec![item_1]
                );
                assert_eq!(
                    store.list_transfer_items("tr-2").await.unwrap(),
                    vec![item_2]
                );
                assert_eq!(
                    store.get_web_session_audit("ws-1").await.unwrap(),
                    Some(audit)
                );

                // Non-terminal transfer delete is rejected; clear_transfer_history removes only terminal.
                assert_eq!(
                    store
                        .delete_transfer_history("tr-2")
                        .await
                        .unwrap_err()
                        .code,
                    ErrorCode::InvalidStateTransition
                );
                assert_eq!(store.clear_transfer_history().await.unwrap(), 1);
                assert_eq!(store.get_transfer("tr-1").await.unwrap(), None);
                assert!(store.list_transfer_items("tr-1").await.unwrap().is_empty());
                assert!(store.get_transfer("tr-2").await.unwrap().is_some());
            });
        }
    }

    #[test]
    fn sqlite_startup_crash_recovery_and_orphan_staging_gc() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let recv_dir = tmp.path().join("receive");
        fs::create_dir_all(&recv_dir).unwrap();

        let layout = DataDirLayout::new(&data_dir).unwrap();
        let staging = StagingPaths::new(&recv_dir).unwrap();

        // Simulate a committed file that must survive crash recovery & staging GC.
        let committed_file = recv_dir.join("already-saved.txt");
        fs::write(&committed_file, b"keep-me-forever").unwrap();

        // Simulate staged .part files left behind by interrupted transfers before crash.
        let part_transferring = staging
            .prepare_part_file("tr-transferring", "item-1")
            .unwrap();
        fs::write(&part_transferring, b"partial-bytes").unwrap();
        let part_verifying = staging.prepare_part_file("tr-verifying", "item-1").unwrap();
        fs::write(&part_verifying, b"uncommitted-bytes").unwrap();

        {
            let store = SqliteStateStore::open_in_data_dir(&layout).unwrap();
            block_on(async {
                // Save all 5 non-terminal states plus 1 already-terminal transfer.
                store
                    .save_transfer(&sample_transfer("tr-draft", TransferState::Draft, 100))
                    .await
                    .unwrap();
                store
                    .save_transfer(&sample_transfer(
                        "tr-offering",
                        TransferState::Offering,
                        200,
                    ))
                    .await
                    .unwrap();
                store
                    .save_transfer(&sample_transfer(
                        "tr-waiting",
                        TransferState::WaitingAcceptance,
                        300,
                    ))
                    .await
                    .unwrap();
                store
                    .save_transfer(&sample_transfer(
                        "tr-transferring",
                        TransferState::Transferring,
                        400,
                    ))
                    .await
                    .unwrap();
                store
                    .save_transfer_items(
                        "tr-transferring",
                        &[sample_item(
                            "item-committed",
                            "tr-transferring",
                            Some(committed_file.to_str().unwrap()),
                        )],
                    )
                    .await
                    .unwrap();
                store
                    .save_transfer(&sample_transfer(
                        "tr-verifying",
                        TransferState::Verifying,
                        500,
                    ))
                    .await
                    .unwrap();
                store
                    .save_transfer(&sample_transfer(
                        "tr-completed",
                        TransferState::Completed,
                        600,
                    ))
                    .await
                    .unwrap();

                // Save open + already-closed web session audits.
                store
                    .save_web_session_audit(&WebSessionAuditRecord {
                        session_id: "ws-active".into(),
                        mode: WebSessionMode::ReceiveFromWeb,
                        channel: ChannelKind::WebLocal,
                        state: WebSessionState::Active,
                        paired_guest_id: None,
                        paired_guest_label: None,
                        preset_transfer_id: None,
                        max_transfers: None,
                        created_at: 100,
                        expires_at: 5000,
                        closed_at: None,
                    })
                    .await
                    .unwrap();
                store
                    .save_web_session_audit(&WebSessionAuditRecord {
                        session_id: "ws-paired".into(),
                        mode: WebSessionMode::Bidirectional,
                        channel: ChannelKind::WebRelay,
                        state: WebSessionState::Paired,
                        paired_guest_id: Some("guest-1".into()),
                        paired_guest_label: Some("Safari".into()),
                        preset_transfer_id: None,
                        max_transfers: Some(1),
                        created_at: 200,
                        expires_at: 5000,
                        closed_at: None,
                    })
                    .await
                    .unwrap();
                store
                    .save_web_session_audit(&WebSessionAuditRecord {
                        session_id: "ws-closed".into(),
                        mode: WebSessionMode::SendToWeb,
                        channel: ChannelKind::WebLocal,
                        state: WebSessionState::Closed,
                        paired_guest_id: None,
                        paired_guest_label: None,
                        preset_transfer_id: None,
                        max_transfers: None,
                        created_at: 300,
                        expires_at: 5000,
                        closed_at: Some(900),
                    })
                    .await
                    .unwrap();
            });
        }

        // Simulate restart: reopen DB, run atomic crash recovery, then GC orphan staging.
        let store = SqliteStateStore::open_in_data_dir(&layout).unwrap();
        let recovery_ts = 1_700_000_999_000;
        let report = store.recover_interrupted_on_startup(recovery_ts).unwrap();

        assert_eq!(report.new_epoch, 1);
        assert_eq!(
            report.interrupted_transfer_ids,
            vec![
                "tr-draft",
                "tr-offering",
                "tr-waiting",
                "tr-transferring",
                "tr-verifying",
            ]
        );
        assert_eq!(report.expired_web_sessions, vec!["ws-active", "ws-paired"]);

        block_on(async {
            // Every interrupted transfer is now failed(RUNTIME_INTERRUPTED) with history retained.
            for id in &report.interrupted_transfer_ids {
                let tr = store.get_transfer(id).await.unwrap().unwrap();
                assert_eq!(tr.state, TransferState::Failed);
                assert_eq!(tr.error_code, Some(ErrorCode::RuntimeInterrupted));
                assert_eq!(tr.finished_at, Some(recovery_ts));
            }
            // Item history with already-committed final_path is preserved.
            let items = store.list_transfer_items("tr-transferring").await.unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(
                items[0].final_path.as_deref(),
                Some(committed_file.to_str().unwrap())
            );

            // Already-completed transfer is untouched.
            let completed = store.get_transfer("tr-completed").await.unwrap().unwrap();
            assert_eq!(completed.state, TransferState::Completed);
            assert_eq!(completed.error_code, None);

            // Open web sessions are expired; closed web session is untouched.
            for ws_id in ["ws-active", "ws-paired"] {
                let ws = store.get_web_session_audit(ws_id).await.unwrap().unwrap();
                assert_eq!(ws.state, WebSessionState::Expired);
                assert_eq!(ws.closed_at, Some(recovery_ts));
            }
            let ws_closed = store
                .get_web_session_audit("ws-closed")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(ws_closed.state, WebSessionState::Closed);
            assert_eq!(ws_closed.closed_at, Some(900));
        });

        // Orphan staging GC removes both interrupted staging dirs while keeping committed_file.
        let removed = staging.gc_orphan_staging(&HashSet::new()).unwrap();
        assert_eq!(removed, 2);
        assert!(!part_transferring.exists());
        assert!(!part_verifying.exists());
        assert_eq!(fs::read(&committed_file).unwrap(), b"keep-me-forever");

        // Second recovery after clean state increments epoch monotonically with zero interrupted items.
        let report2 = store
            .recover_interrupted_on_startup(recovery_ts + 1000)
            .unwrap();
        assert_eq!(report2.new_epoch, 2);
        assert!(report2.interrupted_transfer_ids.is_empty());
        assert!(report2.expired_web_sessions.is_empty());
    }

    #[test]
    fn sqlite_prune_transfer_history_and_file_lock_trait_interop() {
        let store = SqliteStateStore::open_in_memory().unwrap();
        block_on(async {
            for idx in 1..=5u64 {
                let id = format!("tr-done-{idx}");
                let tr = sample_transfer(&id, TransferState::Completed, idx * 1000);
                store.save_transfer(&tr).await.unwrap();
                store
                    .upsert_transfer_item(&sample_item(&format!("it-{idx}"), &id, None))
                    .await
                    .unwrap();
            }
            let active = sample_transfer("tr-in-flight", TransferState::Transferring, 500);
            store.save_transfer(&active).await.unwrap();

            // Keep only the 2 newest terminal transfers; active transfer must remain intact.
            let pruned = store.prune_transfer_history(2).await.unwrap();
            assert_eq!(pruned, 3);
            assert!(store.get_transfer("tr-in-flight").await.unwrap().is_some());
            assert!(store.get_transfer("tr-done-5").await.unwrap().is_some());
            assert!(store.get_transfer("tr-done-4").await.unwrap().is_some());
            assert!(store.get_transfer("tr-done-1").await.unwrap().is_none());
            assert!(store
                .list_transfer_items("tr-done-1")
                .await
                .unwrap()
                .is_empty());
        });

        let tmp = tempdir().unwrap();
        let lock = FileRuntimeLock::new(tmp.path().join(RUNTIME_LOCK_FILE_NAME));
        let owner = RuntimeLockOwner {
            owner_kind: RuntimeOwnerKind::Desktop,
            pid: std::process::id(),
            epoch: 3,
            acquired_at: 1_700_000_000_000,
        };
        lock.acquire(owner.clone()).unwrap();
        assert_eq!(lock.current_owner().unwrap(), Some(owner));
        assert!(lock.ensure_owned_by(3).is_ok());
        assert_eq!(
            lock.release(99).unwrap_err().code,
            ErrorCode::StaleOperationRejected
        );
        lock.release(3).unwrap();
        assert_eq!(lock.current_owner().unwrap(), None);
    }

    #[test]
    fn staging_ensure_receive_directory_auto_creates_and_enforces_security() {
        let tmp = tempdir().unwrap();

        // 1. Deeply nested non-existent receive_directory is auto-created by
        //    `ensure_receive_directory_writable`, `prepare_part_file`, and `commit_atomic`.
        let missing_dir = tmp.path().join("auto").join("nested").join("DazzDrop");
        assert!(!missing_dir.exists());
        let staging = StagingPaths::new(&missing_dir).unwrap();
        let canonical = staging.ensure_receive_directory_writable().unwrap();
        assert!(missing_dir.is_dir());
        assert_eq!(canonical, fs::canonicalize(&missing_dir).unwrap());

        // Removing the directory again: `prepare_part_file` + `commit_atomic` recreate it cleanly.
        fs::remove_dir_all(&missing_dir).unwrap();
        assert!(!missing_dir.exists());
        let part = staging.prepare_part_file("tr-auto", "item-1").unwrap();
        fs::write(&part, b"auto-created payload").unwrap();
        let committed = StagingPaths::commit_atomic(
            &part,
            &missing_dir,
            "folder/file.txt",
            ConflictPolicy::AutoRename,
        )
        .unwrap();
        assert_eq!(fs::read(&committed).unwrap(), b"auto-created payload");

        // 2. Existing regular file at receive_directory is rejected with StoragePathNotWritable.
        let file_as_dir = tmp.path().join("not-a-dir");
        fs::write(&file_as_dir, b"file").unwrap();
        let file_staging = StagingPaths::new(&file_as_dir).unwrap();
        assert_eq!(
            file_staging.ensure_receive_directory().unwrap_err().code,
            ErrorCode::StoragePathNotWritable
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};

            // 3. Symlink receive_directory is rejected with PathSymlinkRejected.
            let real_dir = tmp.path().join("real-dir");
            fs::create_dir_all(&real_dir).unwrap();
            let sym_dir = tmp.path().join("sym-dir");
            symlink(&real_dir, &sym_dir).unwrap();
            let sym_staging = StagingPaths::new(&sym_dir).unwrap();
            assert_eq!(
                sym_staging.ensure_receive_directory().unwrap_err().code,
                ErrorCode::PathSymlinkRejected
            );
            assert_eq!(
                sym_staging
                    .ensure_receive_directory_writable()
                    .unwrap_err()
                    .code,
                ErrorCode::PathSymlinkRejected
            );
            assert_eq!(
                sym_staging
                    .prepare_part_file("tr-sym", "item-1")
                    .unwrap_err()
                    .code,
                ErrorCode::PathSymlinkRejected
            );

            // 4. Read-only directory fails writability probe with StoragePathNotWritable
            //    (skipped when running as root since UID 0 bypasses DAC mode bits).
            let ro_dir = tmp.path().join("readonly-dir");
            fs::create_dir_all(&ro_dir).unwrap();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();
            let ro_staging = StagingPaths::new(&ro_dir).unwrap();
            let probe_res = ro_staging.ensure_receive_directory_writable();
            let is_root = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(ro_dir.join(".root-check"))
                .map(|f| {
                    drop(f);
                    let _ = fs::remove_file(ro_dir.join(".root-check"));
                    true
                })
                .unwrap_or(false);
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();
            if !is_root {
                assert_eq!(
                    probe_res.unwrap_err().code,
                    ErrorCode::StoragePathNotWritable
                );
            }
        }
    }
}
