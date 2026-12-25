//! SQLite WAL persistent state store, versioned forward migrations, and atomic
//! startup crash recovery (`specs/core.md` §2, `docs/architecture.md` §6.3).

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use dazzdrop_core::{
    AutoAcceptPolicy, ChannelKind, ConflictPolicy, ConflictResolution, CoreError, CoreResult,
    DeviceKind, ErrorCode, ItemKind, LocalIdentity, ProtocolAdapterConfig, ProtocolKind,
    ReceiveSettings, TimestampMs, Transfer, TransferDirection, TransferItem, TransferState,
    TrustLevel, TrustRecord, WebSessionMode, WebSessionState,
};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};

use crate::paths::{ensure_private_dir_at, set_file_permissions_0600, DataDirLayout};
use crate::store::{validate_trust_record, RecoveryReport, StateStore, WebSessionAuditRecord};

/// Current forward-migrated SQLite schema version recorded in `meta`.
pub const CURRENT_SCHEMA_VERSION: u32 = 2;

const META_SCHEMA_VERSION: &str = "schema_version";
const META_RUNTIME_EPOCH: &str = "runtime_epoch";
const META_CREATED_AT: &str = "created_at";

const MIGRATION_V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS local_identity (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    device_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    device_kind TEXT NOT NULL CHECK (device_kind IN ('desktop', 'mobile')),
    public_key TEXT NOT NULL,
    key_fingerprint TEXT NOT NULL,
    private_key_ref TEXT NOT NULL,
    runtime_epoch TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS receive_settings (
    singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
    auto_accept_policy TEXT NOT NULL,
    conflict_policy TEXT NOT NULL,
    receive_directory TEXT NOT NULL,
    discoverable INTEGER NOT NULL,
    allow_encrypted_relay INTEGER NOT NULL,
    relay_endpoint TEXT,
    allow_web_sessions INTEGER NOT NULL,
    offer_timeout_seconds INTEGER NOT NULL,
    max_auto_accept_bytes INTEGER,
    keep_history_limit INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS protocol_configs (
    protocol TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL,
    require_pin INTEGER NOT NULL,
    pin_configured INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS trust_records (
    device_id TEXT PRIMARY KEY,
    display_name_snapshot TEXT NOT NULL,
    device_kind TEXT NOT NULL CHECK (device_kind IN ('desktop', 'mobile')),
    pinned_public_key TEXT,
    key_fingerprint TEXT,
    trust_level TEXT NOT NULL CHECK (trust_level IN ('untrusted', 'trusted', 'blocked')),
    paired_via TEXT,
    paired_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_verified_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_trust_records_level ON trust_records(trust_level);

CREATE TABLE IF NOT EXISTS transfers (
    transfer_id TEXT PRIMARY KEY,
    direction TEXT NOT NULL,
    state TEXT NOT NULL,
    protocol TEXT,
    target_protocol TEXT,
    peer_device_id TEXT,
    peer_display_name TEXT,
    channel TEXT,
    web_session_id TEXT,
    conflict_policy_applied TEXT,
    receive_directory_applied TEXT,
    item_count INTEGER NOT NULL,
    total_bytes INTEGER NOT NULL,
    transferred_bytes INTEGER NOT NULL,
    error_code TEXT,
    error_message TEXT,
    expires_at INTEGER,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_transfers_state ON transfers(state);
CREATE INDEX IF NOT EXISTS idx_transfers_created_at ON transfers(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_transfers_dir_state ON transfers(direction, state);

CREATE TABLE IF NOT EXISTS transfer_items (
    item_id TEXT PRIMARY KEY,
    transfer_id TEXT NOT NULL REFERENCES transfers(transfer_id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    relative_path TEXT,
    mime_type TEXT,
    size_bytes INTEGER NOT NULL,
    transferred_bytes INTEGER NOT NULL,
    sha256 TEXT,
    inline_text TEXT,
    source_path TEXT,
    final_path TEXT,
    conflict_resolution TEXT,
    is_clipboard_snapshot INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_transfer_items_transfer_id ON transfer_items(transfer_id);

CREATE TABLE IF NOT EXISTS web_session_audit (
    session_id TEXT PRIMARY KEY,
    mode TEXT NOT NULL,
    channel TEXT NOT NULL,
    state TEXT NOT NULL,
    paired_guest_id TEXT,
    paired_guest_label TEXT,
    preset_transfer_id TEXT,
    max_transfers INTEGER,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    closed_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_web_session_audit_state ON web_session_audit(state);
"#;

const MIGRATION_V2_SQL: &str = r#"
ALTER TABLE receive_settings ADD COLUMN auto_save_media_to_gallery INTEGER NOT NULL DEFAULT 0;
ALTER TABLE receive_settings ADD COLUMN auto_copy_trusted_clipboard_snapshot INTEGER NOT NULL DEFAULT 0;
ALTER TABLE trust_records ADD COLUMN last_lan_endpoints TEXT NOT NULL DEFAULT '[]';
"#;

/// SQLite WAL-backed [`StateStore`] owned exclusively by the `runtime.lock` holder.
///
/// Strictly forbids persisting raw private keys, raw/hashed PINs, volatile
/// `verification_code`s, or live `WebSession` secrets.
pub struct SqliteStateStore {
    conn: Mutex<Connection>,
    db_path: Option<PathBuf>,
}

impl fmt::Debug for SqliteStateStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteStateStore")
            .field("db_path", &self.db_path)
            .finish()
    }
}

impl SqliteStateStore {
    /// Opens (or creates) a SQLite WAL database at `path`, applies owner-only
    /// `0600` permissions on Unix, sets required PRAGMAs, and runs forward migrations.
    pub fn open(path: impl AsRef<Path>) -> CoreResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_private_dir_at(parent)?;
            }
        }

        let mut conn = Connection::open(&path).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to open SQLite database '{}': {err}", path.display()),
            )
        })?;
        set_file_permissions_0600(&path)?;

        configure_pragmas(&conn, true)?;
        run_migrations(&mut conn)?;
        tighten_sqlite_sidecars(&path);

        Ok(Self {
            conn: Mutex::new(conn),
            db_path: Some(path),
        })
    }

    /// Opens `<data_dir>/db.sqlite3`, ensuring `data_dir` exists with `0700` permissions.
    pub fn open_in_data_dir(layout: &DataDirLayout) -> CoreResult<Self> {
        layout.ensure_private_dir()?;
        Self::open(layout.db_path())
    }

    /// Opens an in-memory SQLite database with the full production schema applied.
    pub fn open_in_memory() -> CoreResult<Self> {
        let mut conn = Connection::open_in_memory().map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to open in-memory SQLite database: {err}"),
            )
        })?;
        configure_pragmas(&conn, false)?;
        run_migrations(&mut conn)?;

        Ok(Self {
            conn: Mutex::new(conn),
            db_path: None,
        })
    }

    /// Returns the path of the underlying `db.sqlite3` file, if file-backed.
    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    /// Returns the active SQLite `journal_mode` PRAGMA value (e.g. `"wal"`).
    pub fn journal_mode(&self) -> CoreResult<String> {
        let conn = self.lock_conn()?;
        conn.query_row("PRAGMA journal_mode;", [], |row| row.get(0))
            .map_err(map_sql_err)
    }

    /// Returns the current schema version stored in `meta`.
    pub fn schema_version(&self) -> CoreResult<u32> {
        let conn = self.lock_conn()?;
        let raw: String = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![META_SCHEMA_VERSION],
                |row| row.get(0),
            )
            .map_err(map_sql_err)?;
        raw.parse::<u32>().map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("invalid schema_version '{raw}' in meta: {err}"),
            )
        })
    }

    /// Returns the current `runtime_epoch` counter stored in `meta`.
    pub fn current_runtime_epoch(&self) -> CoreResult<u64> {
        let conn = self.lock_conn()?;
        read_runtime_epoch(&conn)
    }

    /// Executes `PRAGMA wal_checkpoint(TRUNCATE)` for ordered shutdown drain
    /// (`docs/architecture.md` §6.1 step 4).
    pub fn checkpoint_wal(&self) -> CoreResult<()> {
        let conn = self.lock_conn()?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(map_sql_err)?;
        if let Some(path) = &self.db_path {
            tighten_sqlite_sidecars(path);
        }
        Ok(())
    }

    /// Atomically performs startup crash recovery (`specs/core.md` §2.3):
    ///
    /// 1. Transitions all non-terminal `transfers` (`draft | offering | waiting_acceptance
    ///    | transferring | verifying`) to `failed` with `error_code = RUNTIME_INTERRUPTED`
    ///    and `finished_at = now_ms`, retaining both `transfers` and `transfer_items` history.
    /// 2. Marks all open `web_session_audit` rows (`active | paired`) as `expired` with
    ///    `closed_at = now_ms`.
    /// 3. Monotonically increments `runtime_epoch` in `meta`.
    ///
    /// Must ONLY be called after newly acquiring exclusive `runtime.lock`.
    pub fn recover_interrupted_on_startup(
        &self,
        now_ms: TimestampMs,
    ) -> CoreResult<RecoveryReport> {
        let mut conn = self.lock_conn()?;
        let now_i64 = u64_to_i64(now_ms, "now_ms")?;

        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let interrupted_transfer_ids = {
            let mut stmt = tx
                .prepare(
                    "SELECT transfer_id FROM transfers \
                     WHERE state IN ('draft', 'offering', 'waiting_acceptance', 'transferring', 'verifying') \
                     ORDER BY created_at ASC, transfer_id ASC",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(map_sql_err)?;
            collect_rows(rows)?
        };

        tx.execute(
            "UPDATE transfers \
             SET state = 'failed', \
                 error_code = ?1, \
                 error_message = COALESCE(error_message, 'runtime interrupted before transfer completed'), \
                 finished_at = ?2 \
             WHERE state IN ('draft', 'offering', 'waiting_acceptance', 'transferring', 'verifying')",
            params![ErrorCode::RuntimeInterrupted.as_str(), now_i64],
        )
        .map_err(map_sql_err)?;

        let expired_web_sessions = {
            let mut stmt = tx
                .prepare(
                    "SELECT session_id FROM web_session_audit \
                     WHERE state IN ('active', 'paired') \
                     ORDER BY created_at ASC, session_id ASC",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(map_sql_err)?;
            collect_rows(rows)?
        };

        tx.execute(
            "UPDATE web_session_audit \
             SET state = 'expired', closed_at = ?1 \
             WHERE state IN ('active', 'paired')",
            params![now_i64],
        )
        .map_err(map_sql_err)?;

        let current_epoch = read_runtime_epoch(&tx)?;
        let new_epoch = current_epoch
            .checked_add(1)
            .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "runtime_epoch overflow"))?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![META_RUNTIME_EPOCH, new_epoch.to_string()],
        )
        .map_err(map_sql_err)?;

        tx.commit().map_err(map_sql_err)?;

        Ok(RecoveryReport {
            new_epoch,
            interrupted_transfer_ids,
            expired_web_sessions,
        })
    }

    /// Atomically saves a [`Transfer`] and its complete [`TransferItem`] list in a
    /// single transaction.
    pub fn save_transfer_with_items(
        &self,
        transfer: &Transfer,
        items: &[TransferItem],
    ) -> CoreResult<()> {
        for item in items {
            if item.transfer_id != transfer.transfer_id {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "TransferItem '{}' transfer_id '{}' does not match '{}'",
                        item.item_id, item.transfer_id, transfer.transfer_id
                    ),
                ));
            }
        }
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        upsert_transfer_in_conn(&tx, transfer)?;
        tx.execute(
            "DELETE FROM transfer_items WHERE transfer_id = ?1",
            params![transfer.transfer_id],
        )
        .map_err(map_sql_err)?;
        for item in items {
            upsert_transfer_item_in_conn(&tx, item)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    fn lock_conn(&self) -> CoreResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| {
            CoreError::new(ErrorCode::InternalError, "sqlite connection lock poisoned")
        })
    }
}

#[async_trait]
impl StateStore for SqliteStateStore {
    async fn load_identity(&self) -> CoreResult<Option<LocalIdentity>> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT device_id, display_name, device_kind, public_key, key_fingerprint, \
                    private_key_ref, runtime_epoch, created_at, updated_at \
             FROM local_identity WHERE singleton_id = 1",
            [],
            |row| {
                let device_kind_str: String = row.get(2)?;
                let created_at: i64 = row.get(7)?;
                let updated_at: i64 = row.get(8)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    device_kind_str,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    created_at,
                    updated_at,
                ))
            },
        )
        .optional()
        .map_err(map_sql_err)?
        .map(
            |(
                device_id,
                display_name,
                device_kind_str,
                public_key,
                key_fingerprint,
                private_key_ref,
                runtime_epoch,
                created_at,
                updated_at,
            )| {
                Ok(LocalIdentity {
                    device_id,
                    display_name,
                    device_kind: parse_device_kind(&device_kind_str)?,
                    public_key,
                    key_fingerprint,
                    private_key_ref,
                    runtime_epoch,
                    created_at: i64_to_u64(created_at, "local_identity.created_at")?,
                    updated_at: i64_to_u64(updated_at, "local_identity.updated_at")?,
                })
            },
        )
        .transpose()
    }

    async fn save_identity(&self, identity: &LocalIdentity) -> CoreResult<()> {
        if identity.device_kind == DeviceKind::WebGuest {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "LocalIdentity.device_kind must be desktop or mobile",
            ));
        }
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO local_identity ( \
                 singleton_id, device_id, display_name, device_kind, public_key, \
                 key_fingerprint, private_key_ref, runtime_epoch, created_at, updated_at \
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
             ON CONFLICT(singleton_id) DO UPDATE SET \
                 device_id = excluded.device_id, \
                 display_name = excluded.display_name, \
                 device_kind = excluded.device_kind, \
                 public_key = excluded.public_key, \
                 key_fingerprint = excluded.key_fingerprint, \
                 private_key_ref = excluded.private_key_ref, \
                 runtime_epoch = excluded.runtime_epoch, \
                 created_at = excluded.created_at, \
                 updated_at = excluded.updated_at",
            params![
                identity.device_id,
                identity.display_name,
                identity.device_kind.as_str(),
                identity.public_key,
                identity.key_fingerprint,
                identity.private_key_ref,
                identity.runtime_epoch,
                u64_to_i64(identity.created_at, "local_identity.created_at")?,
                u64_to_i64(identity.updated_at, "local_identity.updated_at")?,
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    async fn load_settings(&self) -> CoreResult<Option<ReceiveSettings>> {
        let conn = self.lock_conn()?;
        let row_opt = conn
            .query_row(
                "SELECT auto_accept_policy, conflict_policy, receive_directory, discoverable, \
                        allow_encrypted_relay, relay_endpoint, allow_web_sessions, \
                        offer_timeout_seconds, max_auto_accept_bytes, keep_history_limit, \
                        auto_save_media_to_gallery, auto_copy_trusted_clipboard_snapshot, updated_at \
                 FROM receive_settings WHERE singleton_id = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, Option<i64>>(8)?,
                        row.get::<_, i64>(9)?,
                        row.get::<_, i64>(10)?,
                        row.get::<_, i64>(11)?,
                        row.get::<_, i64>(12)?,
                    ))
                },
            )
            .optional()
            .map_err(map_sql_err)?;

        let Some((
            auto_accept_str,
            conflict_str,
            receive_directory,
            discoverable,
            allow_encrypted_relay,
            relay_endpoint,
            allow_web_sessions,
            offer_timeout_seconds,
            max_auto_accept_bytes,
            keep_history_limit,
            auto_save_media_to_gallery,
            auto_copy_trusted_clipboard_snapshot,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };

        let mut stmt = conn
            .prepare("SELECT protocol, enabled, require_pin, pin_configured FROM protocol_configs")
            .map_err(map_sql_err)?;
        let raw_configs = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .map_err(map_sql_err)?;

        let mut protocol_configs = Vec::new();
        for item in raw_configs {
            let (proto_str, enabled, require_pin, pin_configured) = item.map_err(map_sql_err)?;
            protocol_configs.push(ProtocolAdapterConfig {
                protocol: parse_protocol_kind(&proto_str)?,
                enabled: enabled != 0,
                require_pin: require_pin != 0,
                pin_configured: pin_configured != 0,
            });
        }
        protocol_configs.sort_by_key(|cfg| protocol_sort_order(cfg.protocol));

        let max_auto_accept_bytes = max_auto_accept_bytes
            .map(|v| i64_to_u64(v, "receive_settings.max_auto_accept_bytes"))
            .transpose()?;

        Ok(Some(ReceiveSettings {
            auto_accept_policy: parse_auto_accept_policy(&auto_accept_str)?,
            conflict_policy: parse_conflict_policy(&conflict_str)?,
            receive_directory,
            discoverable: discoverable != 0,
            allow_encrypted_relay: allow_encrypted_relay != 0,
            relay_endpoint,
            allow_web_sessions: allow_web_sessions != 0,
            protocol_configs,
            offer_timeout_seconds: i64_to_u32(
                offer_timeout_seconds,
                "receive_settings.offer_timeout_seconds",
            )?,
            max_auto_accept_bytes,
            keep_history_limit: i64_to_u32(
                keep_history_limit,
                "receive_settings.keep_history_limit",
            )?,
            auto_save_media_to_gallery: auto_save_media_to_gallery != 0,
            auto_copy_trusted_clipboard_snapshot: auto_copy_trusted_clipboard_snapshot != 0,
            updated_at: i64_to_u64(updated_at, "receive_settings.updated_at")?,
        }))
    }

    async fn save_settings(&self, settings: &ReceiveSettings) -> CoreResult<()> {
        for cfg in &settings.protocol_configs {
            if cfg.protocol == ProtocolKind::Dazzdrop && !cfg.enabled {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "native dazzdrop protocol cannot be disabled",
                ));
            }
        }

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let max_auto = settings
            .max_auto_accept_bytes
            .map(|v| u64_to_i64(v, "receive_settings.max_auto_accept_bytes"))
            .transpose()?;

        tx.execute(
            "INSERT INTO receive_settings ( \
                 singleton_id, auto_accept_policy, conflict_policy, receive_directory, \
                 discoverable, allow_encrypted_relay, relay_endpoint, allow_web_sessions, \
                 offer_timeout_seconds, max_auto_accept_bytes, keep_history_limit, \
                 auto_save_media_to_gallery, auto_copy_trusted_clipboard_snapshot, updated_at \
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
             ON CONFLICT(singleton_id) DO UPDATE SET \
                 auto_accept_policy = excluded.auto_accept_policy, \
                 conflict_policy = excluded.conflict_policy, \
                 receive_directory = excluded.receive_directory, \
                 discoverable = excluded.discoverable, \
                 allow_encrypted_relay = excluded.allow_encrypted_relay, \
                 relay_endpoint = excluded.relay_endpoint, \
                 allow_web_sessions = excluded.allow_web_sessions, \
                 offer_timeout_seconds = excluded.offer_timeout_seconds, \
                 max_auto_accept_bytes = excluded.max_auto_accept_bytes, \
                 keep_history_limit = excluded.keep_history_limit, \
                 auto_save_media_to_gallery = excluded.auto_save_media_to_gallery, \
                 auto_copy_trusted_clipboard_snapshot = excluded.auto_copy_trusted_clipboard_snapshot, \
                 updated_at = excluded.updated_at",
            params![
                settings.auto_accept_policy.as_str(),
                settings.conflict_policy.as_str(),
                settings.receive_directory,
                bool_to_i64(settings.discoverable),
                bool_to_i64(settings.allow_encrypted_relay),
                settings.relay_endpoint,
                bool_to_i64(settings.allow_web_sessions),
                i64::from(settings.offer_timeout_seconds),
                max_auto,
                i64::from(settings.keep_history_limit),
                bool_to_i64(settings.auto_save_media_to_gallery),
                bool_to_i64(settings.auto_copy_trusted_clipboard_snapshot),
                u64_to_i64(settings.updated_at, "receive_settings.updated_at")?,
            ],
        )
        .map_err(map_sql_err)?;

        tx.execute("DELETE FROM protocol_configs", [])
            .map_err(map_sql_err)?;
        for cfg in &settings.protocol_configs {
            tx.execute(
                "INSERT INTO protocol_configs (protocol, enabled, require_pin, pin_configured) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(protocol) DO UPDATE SET \
                     enabled = excluded.enabled, \
                     require_pin = excluded.require_pin, \
                     pin_configured = excluded.pin_configured",
                params![
                    cfg.protocol.as_str(),
                    bool_to_i64(cfg.enabled),
                    bool_to_i64(cfg.require_pin),
                    bool_to_i64(cfg.pin_configured),
                ],
            )
            .map_err(map_sql_err)?;
        }

        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    async fn list_trust_records(&self, filter: Option<TrustLevel>) -> CoreResult<Vec<TrustRecord>> {
        let conn = self.lock_conn()?;
        if let Some(level) = filter {
            let mut stmt = conn
                .prepare(
                    "SELECT device_id, display_name_snapshot, device_kind, pinned_public_key, \
                            key_fingerprint, trust_level, paired_via, paired_at, created_at, \
                            updated_at, last_verified_at, last_lan_endpoints \
                     FROM trust_records WHERE trust_level = ?1 ORDER BY device_id ASC",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![level.as_str()], read_trust_record_row)
                .map_err(map_sql_err)?;
            collect_core_rows(rows)
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT device_id, display_name_snapshot, device_kind, pinned_public_key, \
                            key_fingerprint, trust_level, paired_via, paired_at, created_at, \
                            updated_at, last_verified_at, last_lan_endpoints \
                     FROM trust_records ORDER BY device_id ASC",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map([], read_trust_record_row)
                .map_err(map_sql_err)?;
            collect_core_rows(rows)
        }
    }

    async fn get_trust_record(&self, device_id: &str) -> CoreResult<Option<TrustRecord>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT device_id, display_name_snapshot, device_kind, pinned_public_key, \
                        key_fingerprint, trust_level, paired_via, paired_at, created_at, \
                        updated_at, last_verified_at, last_lan_endpoints \
                 FROM trust_records WHERE device_id = ?1",
                params![device_id],
                read_trust_record_row,
            )
            .optional()
            .map_err(map_sql_err)?;
        row.transpose()
    }

    async fn upsert_trust_record(
        &self,
        protocol: ProtocolKind,
        record: &TrustRecord,
    ) -> CoreResult<()> {
        validate_trust_record(protocol, record)?;
        let last_lan_endpoints_json =
            serde_json::to_string(&record.last_lan_endpoints).map_err(|err| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed to serialize trust_records.last_lan_endpoints: {err}"),
                )
            })?;
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO trust_records ( \
                 device_id, display_name_snapshot, device_kind, pinned_public_key, \
                 key_fingerprint, trust_level, paired_via, paired_at, created_at, \
                 updated_at, last_verified_at, last_lan_endpoints \
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
             ON CONFLICT(device_id) DO UPDATE SET \
                 display_name_snapshot = excluded.display_name_snapshot, \
                 device_kind = excluded.device_kind, \
                 pinned_public_key = excluded.pinned_public_key, \
                 key_fingerprint = excluded.key_fingerprint, \
                 trust_level = excluded.trust_level, \
                 paired_via = excluded.paired_via, \
                 paired_at = excluded.paired_at, \
                 created_at = excluded.created_at, \
                 updated_at = excluded.updated_at, \
                 last_verified_at = excluded.last_verified_at, \
                 last_lan_endpoints = excluded.last_lan_endpoints",
            params![
                record.device_id,
                record.display_name_snapshot,
                record.device_kind.as_str(),
                record.pinned_public_key,
                record.key_fingerprint,
                record.trust_level.as_str(),
                record.paired_via,
                opt_u64_to_i64(record.paired_at, "trust_records.paired_at")?,
                u64_to_i64(record.created_at, "trust_records.created_at")?,
                u64_to_i64(record.updated_at, "trust_records.updated_at")?,
                opt_u64_to_i64(record.last_verified_at, "trust_records.last_verified_at")?,
                last_lan_endpoints_json,
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    async fn remove_trust_record(&self, device_id: &str) -> CoreResult<bool> {
        let conn = self.lock_conn()?;
        let affected = conn
            .execute(
                "DELETE FROM trust_records WHERE device_id = ?1",
                params![device_id],
            )
            .map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    async fn save_transfer(&self, transfer: &Transfer) -> CoreResult<()> {
        let conn = self.lock_conn()?;
        upsert_transfer_in_conn(&conn, transfer)
    }

    async fn get_transfer(&self, transfer_id: &str) -> CoreResult<Option<Transfer>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT transfer_id, direction, state, protocol, target_protocol, peer_device_id, \
                        peer_display_name, channel, web_session_id, conflict_policy_applied, \
                        receive_directory_applied, item_count, total_bytes, transferred_bytes, \
                        error_code, error_message, expires_at, created_at, started_at, finished_at \
                 FROM transfers WHERE transfer_id = ?1",
                params![transfer_id],
                read_transfer_row,
            )
            .optional()
            .map_err(map_sql_err)?;
        row.transpose()
    }

    async fn list_transfers(&self, limit: Option<usize>) -> CoreResult<Vec<Transfer>> {
        let conn = self.lock_conn()?;
        if let Some(max) = limit {
            let max_i64 = i64::try_from(max).unwrap_or(i64::MAX);
            let mut stmt = conn
                .prepare(
                    "SELECT transfer_id, direction, state, protocol, target_protocol, peer_device_id, \
                            peer_display_name, channel, web_session_id, conflict_policy_applied, \
                            receive_directory_applied, item_count, total_bytes, transferred_bytes, \
                            error_code, error_message, expires_at, created_at, started_at, finished_at \
                     FROM transfers ORDER BY created_at DESC, transfer_id ASC LIMIT ?1",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![max_i64], read_transfer_row)
                .map_err(map_sql_err)?;
            collect_core_rows(rows)
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT transfer_id, direction, state, protocol, target_protocol, peer_device_id, \
                            peer_display_name, channel, web_session_id, conflict_policy_applied, \
                            receive_directory_applied, item_count, total_bytes, transferred_bytes, \
                            error_code, error_message, expires_at, created_at, started_at, finished_at \
                     FROM transfers ORDER BY created_at DESC, transfer_id ASC",
                )
                .map_err(map_sql_err)?;
            let rows = stmt.query_map([], read_transfer_row).map_err(map_sql_err)?;
            collect_core_rows(rows)
        }
    }

    async fn save_transfer_items(
        &self,
        transfer_id: &str,
        items: &[TransferItem],
    ) -> CoreResult<()> {
        for item in items {
            if item.transfer_id != transfer_id {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "TransferItem '{}' transfer_id '{}' does not match '{}'",
                        item.item_id, item.transfer_id, transfer_id
                    ),
                ));
            }
        }

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM transfers WHERE transfer_id = ?1",
                params![transfer_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        if exists.is_none() {
            return Err(CoreError::new(
                ErrorCode::TransferNotFound,
                format!("transfer '{transfer_id}' not found"),
            ));
        }

        tx.execute(
            "DELETE FROM transfer_items WHERE transfer_id = ?1",
            params![transfer_id],
        )
        .map_err(map_sql_err)?;
        for item in items {
            upsert_transfer_item_in_conn(&tx, item)?;
        }

        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    async fn upsert_transfer_item(&self, item: &TransferItem) -> CoreResult<()> {
        let conn = self.lock_conn()?;
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM transfers WHERE transfer_id = ?1",
                params![item.transfer_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        if exists.is_none() {
            return Err(CoreError::new(
                ErrorCode::TransferNotFound,
                format!("transfer '{}' not found", item.transfer_id),
            ));
        }
        upsert_transfer_item_in_conn(&conn, item)
    }

    async fn list_transfer_items(&self, transfer_id: &str) -> CoreResult<Vec<TransferItem>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT item_id, transfer_id, kind, name, relative_path, mime_type, size_bytes, \
                        transferred_bytes, sha256, inline_text, source_path, final_path, \
                        conflict_resolution, is_clipboard_snapshot \
                 FROM transfer_items WHERE transfer_id = ?1 ORDER BY rowid ASC",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![transfer_id], read_transfer_item_row)
            .map_err(map_sql_err)?;
        collect_core_rows(rows)
    }

    async fn delete_transfer_history(&self, transfer_id: &str) -> CoreResult<bool> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let state_str: Option<String> = tx
            .query_row(
                "SELECT state FROM transfers WHERE transfer_id = ?1",
                params![transfer_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;

        let Some(state_str) = state_str else {
            return Ok(false);
        };

        let state = parse_transfer_state(&state_str)?;
        if !state.is_terminal() {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!("cannot delete non-terminal transfer '{transfer_id}' in state {state}"),
            ));
        }

        let affected = tx
            .execute(
                "DELETE FROM transfers WHERE transfer_id = ?1",
                params![transfer_id],
            )
            .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    async fn clear_transfer_history(&self) -> CoreResult<usize> {
        let conn = self.lock_conn()?;
        let affected = conn
            .execute(
                "DELETE FROM transfers \
                 WHERE state IN ('completed', 'rejected', 'cancelled', 'failed', 'expired')",
                [],
            )
            .map_err(map_sql_err)?;
        Ok(affected)
    }

    async fn prune_transfer_history(&self, keep_limit: usize) -> CoreResult<usize> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        let keep_i64 = i64::try_from(keep_limit).unwrap_or(i64::MAX);
        let stale_ids = {
            let mut stmt = tx
                .prepare(
                    "SELECT transfer_id FROM transfers \
                     WHERE state IN ('completed', 'rejected', 'cancelled', 'failed', 'expired') \
                     ORDER BY COALESCE(finished_at, created_at) DESC, created_at DESC, transfer_id ASC \
                     LIMIT -1 OFFSET ?1",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![keep_i64], |row| row.get::<_, String>(0))
                .map_err(map_sql_err)?;
            collect_rows(rows)?
        };

        for id in &stale_ids {
            tx.execute("DELETE FROM transfers WHERE transfer_id = ?1", params![id])
                .map_err(map_sql_err)?;
        }

        tx.commit().map_err(map_sql_err)?;
        Ok(stale_ids.len())
    }

    async fn save_web_session_audit(&self, record: &WebSessionAuditRecord) -> CoreResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO web_session_audit ( \
                 session_id, mode, channel, state, paired_guest_id, paired_guest_label, \
                 preset_transfer_id, max_transfers, created_at, expires_at, closed_at \
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
             ON CONFLICT(session_id) DO UPDATE SET \
                 mode = excluded.mode, \
                 channel = excluded.channel, \
                 state = excluded.state, \
                 paired_guest_id = excluded.paired_guest_id, \
                 paired_guest_label = excluded.paired_guest_label, \
                 preset_transfer_id = excluded.preset_transfer_id, \
                 max_transfers = excluded.max_transfers, \
                 created_at = excluded.created_at, \
                 expires_at = excluded.expires_at, \
                 closed_at = excluded.closed_at",
            params![
                record.session_id,
                record.mode.as_str(),
                record.channel.as_str(),
                record.state.as_str(),
                record.paired_guest_id,
                record.paired_guest_label,
                record.preset_transfer_id,
                record.max_transfers.map(i64::from),
                u64_to_i64(record.created_at, "web_session_audit.created_at")?,
                u64_to_i64(record.expires_at, "web_session_audit.expires_at")?,
                opt_u64_to_i64(record.closed_at, "web_session_audit.closed_at")?,
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    async fn get_web_session_audit(
        &self,
        session_id: &str,
    ) -> CoreResult<Option<WebSessionAuditRecord>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT session_id, mode, channel, state, paired_guest_id, paired_guest_label, \
                        preset_transfer_id, max_transfers, created_at, expires_at, closed_at \
                 FROM web_session_audit WHERE session_id = ?1",
                params![session_id],
                read_web_session_audit_row,
            )
            .optional()
            .map_err(map_sql_err)?;
        row.transpose()
    }

    async fn list_web_session_audits(
        &self,
        state_filter: Option<WebSessionState>,
    ) -> CoreResult<Vec<WebSessionAuditRecord>> {
        let conn = self.lock_conn()?;
        if let Some(state) = state_filter {
            let mut stmt = conn
                .prepare(
                    "SELECT session_id, mode, channel, state, paired_guest_id, paired_guest_label, \
                            preset_transfer_id, max_transfers, created_at, expires_at, closed_at \
                     FROM web_session_audit WHERE state = ?1 \
                     ORDER BY created_at DESC, session_id ASC",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![state.as_str()], read_web_session_audit_row)
                .map_err(map_sql_err)?;
            collect_core_rows(rows)
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT session_id, mode, channel, state, paired_guest_id, paired_guest_label, \
                            preset_transfer_id, max_transfers, created_at, expires_at, closed_at \
                     FROM web_session_audit \
                     ORDER BY created_at DESC, session_id ASC",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map([], read_web_session_audit_row)
                .map_err(map_sql_err)?;
            collect_core_rows(rows)
        }
    }

    async fn recover_interrupted(&self, now_ms: TimestampMs) -> CoreResult<RecoveryReport> {
        self.recover_interrupted_on_startup(now_ms)
    }

    async fn next_runtime_epoch(&self) -> CoreResult<u64> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let current = read_runtime_epoch(&tx)?;
        let next = current
            .checked_add(1)
            .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "runtime_epoch overflow"))?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![META_RUNTIME_EPOCH, next.to_string()],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(next)
    }
}

fn configure_pragmas(conn: &Connection, file_backed: bool) -> CoreResult<()> {
    if file_backed {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; \
             PRAGMA foreign_keys = ON; \
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(map_sql_err)?;
    } else {
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; \
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(map_sql_err)?;
    }
    Ok(())
}

fn run_migrations(conn: &mut Connection) -> CoreResult<()> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_sql_err)?;

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )
    .map_err(map_sql_err)?;

    let current_version: u32 = match tx
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![META_SCHEMA_VERSION],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(map_sql_err)?
    {
        Some(raw) => raw.parse::<u32>().map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("corrupt schema_version '{raw}': {err}"),
            )
        })?,
        None => 0,
    };

    if current_version > CURRENT_SCHEMA_VERSION {
        return Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!(
                "database schema version {current_version} is newer than supported version {CURRENT_SCHEMA_VERSION}"
            ),
        ));
    }

    if current_version < 1 {
        tx.execute_batch(MIGRATION_V1_SQL).map_err(map_sql_err)?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        tx.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, ?2)",
            params![META_RUNTIME_EPOCH, "0"],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, ?2)",
            params![META_CREATED_AT, now_ms.to_string()],
        )
        .map_err(map_sql_err)?;
    }

    if current_version < 2 {
        tx.execute_batch(MIGRATION_V2_SQL).map_err(map_sql_err)?;
    }

    if current_version < CURRENT_SCHEMA_VERSION {
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![META_SCHEMA_VERSION, CURRENT_SCHEMA_VERSION.to_string()],
        )
        .map_err(map_sql_err)?;
    }

    tx.commit().map_err(map_sql_err)?;
    Ok(())
}

fn tighten_sqlite_sidecars(db_path: &Path) {
    let _ = set_file_permissions_0600(db_path);
    for suffix in ["-wal", "-shm"] {
        let mut os = db_path.as_os_str().to_os_string();
        os.push(suffix);
        let sidecar = PathBuf::from(os);
        if sidecar.exists() {
            let _ = set_file_permissions_0600(&sidecar);
        }
    }
}

fn read_runtime_epoch(conn: &Connection) -> CoreResult<u64> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![META_RUNTIME_EPOCH],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    match raw {
        Some(s) => s.parse::<u64>().map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("corrupt runtime_epoch '{s}' in meta: {err}"),
            )
        }),
        None => Ok(0),
    }
}

fn upsert_transfer_in_conn(conn: &Connection, transfer: &Transfer) -> CoreResult<()> {
    // Uses ON CONFLICT DO UPDATE (never INSERT OR REPLACE) so existing
    // `transfer_items` rows are NOT wiped by `ON DELETE CASCADE`.
    // Volatile `verification_code` is intentionally never persisted.
    conn.execute(
        "INSERT INTO transfers ( \
             transfer_id, direction, state, protocol, target_protocol, peer_device_id, \
             peer_display_name, channel, web_session_id, conflict_policy_applied, \
             receive_directory_applied, item_count, total_bytes, transferred_bytes, \
             error_code, error_message, expires_at, created_at, started_at, finished_at \
         ) VALUES ( \
             ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, \
             ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20 \
         ) \
         ON CONFLICT(transfer_id) DO UPDATE SET \
             direction = excluded.direction, \
             state = excluded.state, \
             protocol = excluded.protocol, \
             target_protocol = excluded.target_protocol, \
             peer_device_id = excluded.peer_device_id, \
             peer_display_name = excluded.peer_display_name, \
             channel = excluded.channel, \
             web_session_id = excluded.web_session_id, \
             conflict_policy_applied = excluded.conflict_policy_applied, \
             receive_directory_applied = excluded.receive_directory_applied, \
             item_count = excluded.item_count, \
             total_bytes = excluded.total_bytes, \
             transferred_bytes = excluded.transferred_bytes, \
             error_code = excluded.error_code, \
             error_message = excluded.error_message, \
             expires_at = excluded.expires_at, \
             created_at = excluded.created_at, \
             started_at = excluded.started_at, \
             finished_at = excluded.finished_at",
        params![
            transfer.transfer_id,
            transfer.direction.as_str(),
            transfer.state.as_str(),
            transfer.protocol.map(ProtocolKind::as_str),
            transfer.target_protocol.map(ProtocolKind::as_str),
            transfer.peer_device_id,
            transfer.peer_display_name,
            transfer.channel.map(ChannelKind::as_str),
            transfer.web_session_id,
            transfer.conflict_policy_applied.map(ConflictPolicy::as_str),
            transfer.receive_directory_applied,
            i64::from(transfer.item_count),
            u64_to_i64(transfer.total_bytes, "transfers.total_bytes")?,
            u64_to_i64(transfer.transferred_bytes, "transfers.transferred_bytes")?,
            transfer.error_code.map(ErrorCode::as_str),
            transfer.error_message,
            opt_u64_to_i64(transfer.expires_at, "transfers.expires_at")?,
            u64_to_i64(transfer.created_at, "transfers.created_at")?,
            opt_u64_to_i64(transfer.started_at, "transfers.started_at")?,
            opt_u64_to_i64(transfer.finished_at, "transfers.finished_at")?,
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn upsert_transfer_item_in_conn(conn: &Connection, item: &TransferItem) -> CoreResult<()> {
    conn.execute(
        "INSERT INTO transfer_items ( \
             item_id, transfer_id, kind, name, relative_path, mime_type, size_bytes, \
             transferred_bytes, sha256, inline_text, source_path, final_path, \
             conflict_resolution, is_clipboard_snapshot \
         ) VALUES ( \
             ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14 \
         ) \
         ON CONFLICT(item_id) DO UPDATE SET \
             transfer_id = excluded.transfer_id, \
             kind = excluded.kind, \
             name = excluded.name, \
             relative_path = excluded.relative_path, \
             mime_type = excluded.mime_type, \
             size_bytes = excluded.size_bytes, \
             transferred_bytes = excluded.transferred_bytes, \
             sha256 = excluded.sha256, \
             inline_text = excluded.inline_text, \
             source_path = excluded.source_path, \
             final_path = excluded.final_path, \
             conflict_resolution = excluded.conflict_resolution, \
             is_clipboard_snapshot = excluded.is_clipboard_snapshot",
        params![
            item.item_id,
            item.transfer_id,
            item.kind.as_str(),
            item.name,
            item.relative_path,
            item.mime_type,
            u64_to_i64(item.size_bytes, "transfer_items.size_bytes")?,
            u64_to_i64(item.transferred_bytes, "transfer_items.transferred_bytes")?,
            item.sha256,
            item.inline_text,
            item.source_path,
            item.final_path,
            item.conflict_resolution.map(ConflictResolution::as_str),
            bool_to_i64(item.is_clipboard_snapshot),
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn read_trust_record_row(row: &Row<'_>) -> rusqlite::Result<CoreResult<TrustRecord>> {
    let device_id: String = row.get(0)?;
    let display_name_snapshot: String = row.get(1)?;
    let device_kind_str: String = row.get(2)?;
    let pinned_public_key: Option<String> = row.get(3)?;
    let key_fingerprint: Option<String> = row.get(4)?;
    let trust_level_str: String = row.get(5)?;
    let paired_via: Option<String> = row.get(6)?;
    let paired_at: Option<i64> = row.get(7)?;
    let created_at: i64 = row.get(8)?;
    let updated_at: i64 = row.get(9)?;
    let last_verified_at: Option<i64> = row.get(10)?;
    let last_lan_endpoints_json: String = row.get(11)?;

    Ok((|| {
        let last_lan_endpoints: Vec<String> = serde_json::from_str(&last_lan_endpoints_json)
            .map_err(|err| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("invalid trust_records.last_lan_endpoints JSON: {err}"),
                )
            })?;
        Ok(TrustRecord {
            device_id,
            display_name_snapshot,
            device_kind: parse_device_kind(&device_kind_str)?,
            pinned_public_key,
            key_fingerprint,
            trust_level: parse_trust_level(&trust_level_str)?,
            paired_via,
            paired_at: opt_i64_to_u64(paired_at, "trust_records.paired_at")?,
            created_at: i64_to_u64(created_at, "trust_records.created_at")?,
            updated_at: i64_to_u64(updated_at, "trust_records.updated_at")?,
            last_verified_at: opt_i64_to_u64(last_verified_at, "trust_records.last_verified_at")?,
            last_lan_endpoints,
        })
    })())
}

fn read_transfer_row(row: &Row<'_>) -> rusqlite::Result<CoreResult<Transfer>> {
    let transfer_id: String = row.get(0)?;
    let direction_str: String = row.get(1)?;
    let state_str: String = row.get(2)?;
    let protocol_str: Option<String> = row.get(3)?;
    let target_protocol_str: Option<String> = row.get(4)?;
    let peer_device_id: Option<String> = row.get(5)?;
    let peer_display_name: Option<String> = row.get(6)?;
    let channel_str: Option<String> = row.get(7)?;
    let web_session_id: Option<String> = row.get(8)?;
    let conflict_policy_str: Option<String> = row.get(9)?;
    let receive_directory_applied: Option<String> = row.get(10)?;
    let item_count: i64 = row.get(11)?;
    let total_bytes: i64 = row.get(12)?;
    let transferred_bytes: i64 = row.get(13)?;
    let error_code_str: Option<String> = row.get(14)?;
    let error_message: Option<String> = row.get(15)?;
    let expires_at: Option<i64> = row.get(16)?;
    let created_at: i64 = row.get(17)?;
    let started_at: Option<i64> = row.get(18)?;
    let finished_at: Option<i64> = row.get(19)?;

    Ok((|| {
        Ok(Transfer {
            transfer_id,
            direction: parse_transfer_direction(&direction_str)?,
            state: parse_transfer_state(&state_str)?,
            protocol: protocol_str
                .as_deref()
                .map(parse_protocol_kind)
                .transpose()?,
            target_protocol: target_protocol_str
                .as_deref()
                .map(parse_protocol_kind)
                .transpose()?,
            peer_device_id,
            peer_display_name,
            channel: channel_str.as_deref().map(parse_channel_kind).transpose()?,
            verification_code: None,
            web_session_id,
            conflict_policy_applied: conflict_policy_str
                .as_deref()
                .map(parse_conflict_policy)
                .transpose()?,
            receive_directory_applied,
            item_count: i64_to_u32(item_count, "transfers.item_count")?,
            total_bytes: i64_to_u64(total_bytes, "transfers.total_bytes")?,
            transferred_bytes: i64_to_u64(transferred_bytes, "transfers.transferred_bytes")?,
            error_code: error_code_str
                .as_deref()
                .map(parse_error_code)
                .transpose()?,
            error_message,
            expires_at: opt_i64_to_u64(expires_at, "transfers.expires_at")?,
            created_at: i64_to_u64(created_at, "transfers.created_at")?,
            started_at: opt_i64_to_u64(started_at, "transfers.started_at")?,
            finished_at: opt_i64_to_u64(finished_at, "transfers.finished_at")?,
        })
    })())
}

fn read_transfer_item_row(row: &Row<'_>) -> rusqlite::Result<CoreResult<TransferItem>> {
    let item_id: String = row.get(0)?;
    let transfer_id: String = row.get(1)?;
    let kind_str: String = row.get(2)?;
    let name: String = row.get(3)?;
    let relative_path: Option<String> = row.get(4)?;
    let mime_type: Option<String> = row.get(5)?;
    let size_bytes: i64 = row.get(6)?;
    let transferred_bytes: i64 = row.get(7)?;
    let sha256: Option<String> = row.get(8)?;
    let inline_text: Option<String> = row.get(9)?;
    let source_path: Option<String> = row.get(10)?;
    let final_path: Option<String> = row.get(11)?;
    let conflict_resolution_str: Option<String> = row.get(12)?;
    let is_clipboard_snapshot: i64 = row.get(13)?;

    Ok((|| {
        Ok(TransferItem {
            item_id,
            transfer_id,
            kind: parse_item_kind(&kind_str)?,
            name,
            relative_path,
            mime_type,
            size_bytes: i64_to_u64(size_bytes, "transfer_items.size_bytes")?,
            transferred_bytes: i64_to_u64(transferred_bytes, "transfer_items.transferred_bytes")?,
            sha256,
            inline_text,
            source_path,
            final_path,
            conflict_resolution: conflict_resolution_str
                .as_deref()
                .map(parse_conflict_resolution)
                .transpose()?,
            is_clipboard_snapshot: is_clipboard_snapshot != 0,
            thumbnail: None,
        })
    })())
}

fn read_web_session_audit_row(
    row: &Row<'_>,
) -> rusqlite::Result<CoreResult<WebSessionAuditRecord>> {
    let session_id: String = row.get(0)?;
    let mode_str: String = row.get(1)?;
    let channel_str: String = row.get(2)?;
    let state_str: String = row.get(3)?;
    let paired_guest_id: Option<String> = row.get(4)?;
    let paired_guest_label: Option<String> = row.get(5)?;
    let preset_transfer_id: Option<String> = row.get(6)?;
    let max_transfers: Option<i64> = row.get(7)?;
    let created_at: i64 = row.get(8)?;
    let expires_at: i64 = row.get(9)?;
    let closed_at: Option<i64> = row.get(10)?;

    Ok((|| {
        Ok(WebSessionAuditRecord {
            session_id,
            mode: parse_web_session_mode(&mode_str)?,
            channel: parse_channel_kind(&channel_str)?,
            state: parse_web_session_state(&state_str)?,
            paired_guest_id,
            paired_guest_label,
            preset_transfer_id,
            max_transfers: max_transfers
                .map(|v| i64_to_u32(v, "web_session_audit.max_transfers"))
                .transpose()?,
            created_at: i64_to_u64(created_at, "web_session_audit.created_at")?,
            expires_at: i64_to_u64(expires_at, "web_session_audit.expires_at")?,
            closed_at: opt_i64_to_u64(closed_at, "web_session_audit.closed_at")?,
        })
    })())
}

fn collect_rows<T, I>(iter: I) -> CoreResult<Vec<T>>
where
    I: Iterator<Item = rusqlite::Result<T>>,
{
    let mut out = Vec::new();
    for item in iter {
        out.push(item.map_err(map_sql_err)?);
    }
    Ok(out)
}

fn collect_core_rows<T, I>(iter: I) -> CoreResult<Vec<T>>
where
    I: Iterator<Item = rusqlite::Result<CoreResult<T>>>,
{
    let mut out = Vec::new();
    for item in iter {
        out.push(item.map_err(map_sql_err)??);
    }
    Ok(out)
}

fn map_sql_err(err: rusqlite::Error) -> CoreError {
    CoreError::new(ErrorCode::StorageIoError, format!("sqlite error: {err}"))
}

fn bool_to_i64(value: bool) -> i64 {
    i64::from(value)
}

fn u64_to_i64(value: u64, field: &str) -> CoreResult<i64> {
    i64::try_from(value).map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("{field} value {value} exceeds SQLite INTEGER maximum"),
        )
    })
}

fn opt_u64_to_i64(value: Option<u64>, field: &str) -> CoreResult<Option<i64>> {
    value.map(|v| u64_to_i64(v, field)).transpose()
}

fn i64_to_u64(value: i64, field: &str) -> CoreResult<u64> {
    u64::try_from(value).map_err(|_| {
        CoreError::new(
            ErrorCode::StorageIoError,
            format!("negative integer {value} stored in {field}"),
        )
    })
}

fn opt_i64_to_u64(value: Option<i64>, field: &str) -> CoreResult<Option<u64>> {
    value.map(|v| i64_to_u64(v, field)).transpose()
}

fn i64_to_u32(value: i64, field: &str) -> CoreResult<u32> {
    u32::try_from(value).map_err(|_| {
        CoreError::new(
            ErrorCode::StorageIoError,
            format!("out-of-range integer {value} stored in {field}"),
        )
    })
}

fn protocol_sort_order(protocol: ProtocolKind) -> usize {
    match protocol {
        ProtocolKind::Dazzdrop => 0,
        ProtocolKind::QuickShare => 1,
        ProtocolKind::Airdrop => 2,
        ProtocolKind::Localsend => 3,
    }
}

fn parse_device_kind(raw: &str) -> CoreResult<DeviceKind> {
    match raw {
        "desktop" => Ok(DeviceKind::Desktop),
        "mobile" => Ok(DeviceKind::Mobile),
        "web_guest" => Ok(DeviceKind::WebGuest),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown device_kind '{raw}' in sqlite"),
        )),
    }
}

fn parse_protocol_kind(raw: &str) -> CoreResult<ProtocolKind> {
    match raw {
        "dazzdrop" => Ok(ProtocolKind::Dazzdrop),
        "quick_share" => Ok(ProtocolKind::QuickShare),
        "airdrop" => Ok(ProtocolKind::Airdrop),
        "localsend" => Ok(ProtocolKind::Localsend),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown protocol '{raw}' in sqlite"),
        )),
    }
}

fn parse_auto_accept_policy(raw: &str) -> CoreResult<AutoAcceptPolicy> {
    match raw {
        "always_ask" => Ok(AutoAcceptPolicy::AlwaysAsk),
        "trusted_only" => Ok(AutoAcceptPolicy::TrustedOnly),
        "never_receive" => Ok(AutoAcceptPolicy::NeverReceive),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown auto_accept_policy '{raw}' in sqlite"),
        )),
    }
}

fn parse_conflict_policy(raw: &str) -> CoreResult<ConflictPolicy> {
    match raw {
        "auto_rename" => Ok(ConflictPolicy::AutoRename),
        "overwrite" => Ok(ConflictPolicy::Overwrite),
        "skip" => Ok(ConflictPolicy::Skip),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown conflict_policy '{raw}' in sqlite"),
        )),
    }
}

fn parse_conflict_resolution(raw: &str) -> CoreResult<ConflictResolution> {
    match raw {
        "none" => Ok(ConflictResolution::None),
        "renamed" => Ok(ConflictResolution::Renamed),
        "overwritten" => Ok(ConflictResolution::Overwritten),
        "skipped" => Ok(ConflictResolution::Skipped),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown conflict_resolution '{raw}' in sqlite"),
        )),
    }
}

fn parse_trust_level(raw: &str) -> CoreResult<TrustLevel> {
    match raw {
        "untrusted" => Ok(TrustLevel::Untrusted),
        "trusted" => Ok(TrustLevel::Trusted),
        "blocked" => Ok(TrustLevel::Blocked),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown trust_level '{raw}' in sqlite"),
        )),
    }
}

fn parse_transfer_direction(raw: &str) -> CoreResult<TransferDirection> {
    match raw {
        "outgoing" => Ok(TransferDirection::Outgoing),
        "incoming" => Ok(TransferDirection::Incoming),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown transfer direction '{raw}' in sqlite"),
        )),
    }
}

fn parse_transfer_state(raw: &str) -> CoreResult<TransferState> {
    match raw {
        "draft" => Ok(TransferState::Draft),
        "offering" => Ok(TransferState::Offering),
        "waiting_acceptance" => Ok(TransferState::WaitingAcceptance),
        "transferring" => Ok(TransferState::Transferring),
        "verifying" => Ok(TransferState::Verifying),
        "completed" => Ok(TransferState::Completed),
        "rejected" => Ok(TransferState::Rejected),
        "cancelled" => Ok(TransferState::Cancelled),
        "failed" => Ok(TransferState::Failed),
        "expired" => Ok(TransferState::Expired),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown transfer state '{raw}' in sqlite"),
        )),
    }
}

fn parse_channel_kind(raw: &str) -> CoreResult<ChannelKind> {
    match raw {
        "lan_direct" => Ok(ChannelKind::LanDirect),
        "proximity_direct" => Ok(ChannelKind::ProximityDirect),
        "encrypted_relay" => Ok(ChannelKind::EncryptedRelay),
        "web_local" => Ok(ChannelKind::WebLocal),
        "web_relay" => Ok(ChannelKind::WebRelay),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown channel '{raw}' in sqlite"),
        )),
    }
}

fn parse_item_kind(raw: &str) -> CoreResult<ItemKind> {
    match raw {
        "file" => Ok(ItemKind::File),
        "directory" => Ok(ItemKind::Directory),
        "text" => Ok(ItemKind::Text),
        "link" => Ok(ItemKind::Link),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown item kind '{raw}' in sqlite"),
        )),
    }
}

fn parse_web_session_mode(raw: &str) -> CoreResult<WebSessionMode> {
    match raw {
        "receive_from_web" => Ok(WebSessionMode::ReceiveFromWeb),
        "send_to_web" => Ok(WebSessionMode::SendToWeb),
        "bidirectional" => Ok(WebSessionMode::Bidirectional),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown web session mode '{raw}' in sqlite"),
        )),
    }
}

fn parse_web_session_state(raw: &str) -> CoreResult<WebSessionState> {
    match raw {
        "active" => Ok(WebSessionState::Active),
        "paired" => Ok(WebSessionState::Paired),
        "closed" => Ok(WebSessionState::Closed),
        "expired" => Ok(WebSessionState::Expired),
        _ => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("unknown web session state '{raw}' in sqlite"),
        )),
    }
}

fn parse_error_code(raw: &str) -> CoreResult<ErrorCode> {
    ErrorCode::ALL
        .iter()
        .copied()
        .find(|code| code.as_str() == raw)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("unknown error_code '{raw}' in sqlite"),
            )
        })
}
