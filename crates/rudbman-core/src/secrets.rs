//! Storage of connection secrets in the operating system keychain.
//!
//! Secrets are keyed by the
//! [`ConnectionProfile`](crate::ConnectionProfile) identifier inside the
//! `rudbman` service namespace, so neither `connections.json` nor a profile
//! struct ever contains a password.
//!
//! A profile has several secrets to keep apart — the database password, the SSH
//! bastion's password or key passphrase, and one for each jump host before the
//! bastion — so the account name carries a [`SecretSlot`]: the plain profile id
//! for the connection, `<id>:tunnel` for the bastion, `<id>:jump:<hop-id>` for
//! a jump host. See the architecture document, §8 and §9.2.
//!
//! The backing store is the platform default provided by `keyring` 4.x: the
//! Windows Credential Manager, the macOS Keychain, or the freedesktop Secret
//! Service. Machines without any of those (a headless Linux box, for instance)
//! are supported in a degraded mode: [`init`] reports the failure and
//! [`SecretStore::get`] then behaves as if no secret had ever been saved.
//!
//! A Secret Service with no default keyring — a desktop that never created the
//! login keyring, as Xfce on MX Linux leaves it — refuses every write with
//! "result not returned from SS API": `keyring` saves into the default keyring
//! and cannot create one. [`SecretStore::set`] creates it then, through the
//! service's own prompt for the new keyring's password, and saves again.

use std::fmt;
use std::sync::OnceLock;

use anyhow::{Result, anyhow};
use keyring::{Entry, Error as KeyringError};
use uuid::Uuid;

/// Service namespace used for every credential rudbman stores.
const SERVICE: &str = "rudbman";

/// Suffix appended to the profile id for the tunnel's secret.
const TUNNEL_SUFFIX: &str = ":tunnel";

/// Infix between the profile id and a jump host's id for that hop's secret.
const JUMP_INFIX: &str = ":jump:";

/// Account name used by [`init`] to force the credential store to load.
///
/// Building an entry never creates a credential, so this leaves no trace in the
/// keychain.
const INIT_PROBE_ACCOUNT: &str = "__rudbman_store_probe__";

/// Cached outcome of the first [`init`] call: `None` on success, otherwise the
/// rendered error.
static INIT_OUTCOME: OnceLock<Option<String>> = OnceLock::new();

/// Which of a profile's secrets an operation addresses.
///
/// A connection through a bastion needs two independent credentials, and they
/// are rotated independently, so they get one keychain entry each rather than
/// one entry holding both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretSlot {
    /// The database password, stored under the bare profile id.
    Connection,
    /// The SSH tunnel's password or key passphrase, stored under
    /// `<profile-id>:tunnel`.
    Tunnel,
    /// The password or key passphrase of the tunnel's jump host with this
    /// [`id`](rudbkit_core::JumpHost::id), stored under
    /// `<profile-id>:jump:<hop-id>`. Keyed by the hop's id rather than its
    /// place, so that removing one hop leaves every other hop's secret its own.
    Jump(Uuid),
}

impl SecretSlot {
    /// Keychain account name for this slot of the profile `id`.
    fn account(self, id: Uuid) -> String {
        match self {
            Self::Connection => id.to_string(),
            Self::Tunnel => format!("{id}{TUNNEL_SUFFIX}"),
            Self::Jump(hop) => format!("{id}{JUMP_INFIX}{hop}"),
        }
    }
}

impl fmt::Display for SecretSlot {
    /// Names the slot for log and error messages.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connection => f.write_str("connection"),
            Self::Tunnel => f.write_str("tunnel"),
            Self::Jump(_) => f.write_str("jump host"),
        }
    }
}

/// Install the platform credential store.
///
/// Call this once during start-up. Repeated calls are cheap and return the same
/// result as the first one; the store is installed at most once per process.
///
/// # Errors
///
/// Fails when the platform has no usable credential store (a locked or absent
/// Secret Service, for example). Callers may ignore the error and keep running:
/// [`SecretStore::get`] degrades to "no stored secret" in that case, while
/// [`SecretStore::set`] reports the failure.
pub fn init() -> Result<()> {
    // `keyring::Entry::new` installs the platform default store the first time
    // it runs, which is the only way this crate exposes that step.
    let outcome = INIT_OUTCOME.get_or_init(|| match Entry::new(SERVICE, INIT_PROBE_ACCOUNT) {
        Ok(_) => None,
        Err(err) => Some(err.to_string()),
    });
    match outcome {
        None => Ok(()),
        Some(err) => Err(anyhow!("no usable credential store on this system: {err}")),
    }
}

/// Accessor for the OS keychain, keyed by profile identifier and slot.
///
/// The type is a namespace only; there is nothing to construct.
pub struct SecretStore;

impl SecretStore {
    /// Build the keychain entry for `id`/`slot`, or `None` when no store is
    /// installed.
    fn entry(id: Uuid, slot: SecretSlot) -> Result<Option<Entry>> {
        match Entry::new(SERVICE, &slot.account(id)) {
            Ok(entry) => Ok(Some(entry)),
            Err(KeyringError::NoDefaultStore) => Ok(None),
            Err(err) => Err(anyhow!(
                "failed to address the {slot} keychain entry for {id}: {err}"
            )),
        }
    }

    /// Read the secret saved for the profile `id` in `slot`.
    ///
    /// Returns `Ok(None)` when nothing is stored, and also when the platform has
    /// no usable keychain at all, so that the application keeps working without
    /// one — the user is asked for the password instead.
    ///
    /// # Errors
    ///
    /// Fails only when a working keychain refuses the read (locked store,
    /// denied access, non-UTF-8 payload).
    pub fn get(id: Uuid, slot: SecretSlot) -> Result<Option<String>> {
        if let Err(err) = init() {
            log::warn!("treating the {slot} secret for {id} as absent: {err:#}");
            return Ok(None);
        }
        let Some(entry) = Self::entry(id, slot)? else {
            return Ok(None);
        };
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(err) => Err(anyhow!(
                "failed to read the {slot} keychain entry for {id}: {err}"
            )),
        }
    }

    /// Save `secret` for the profile `id` in `slot`, replacing any previous
    /// value.
    ///
    /// # Errors
    ///
    /// Fails when no credential store is available or when the store rejects
    /// the write. Unlike [`SecretStore::get`] this never fails silently: a
    /// secret the user asked to save must not vanish unnoticed.
    pub fn set(id: Uuid, slot: SecretSlot, secret: &str) -> Result<()> {
        init()?;
        let entry = Self::entry(id, slot)?.ok_or_else(|| {
            anyhow!("no credential store available to save the {slot} secret for {id}")
        })?;
        store_password(&entry, secret)
            .map_err(|err| anyhow!("failed to save the {slot} keychain entry for {id}: {err:#}"))
    }

    /// Delete the secret saved for the profile `id` in `slot`.
    ///
    /// Deleting a secret that does not exist succeeds, as does deleting on a
    /// machine without a credential store: in both cases nothing is left behind.
    ///
    /// # Errors
    ///
    /// Fails when a working keychain refuses the deletion.
    pub fn delete(id: Uuid, slot: SecretSlot) -> Result<()> {
        if let Err(err) = init() {
            log::warn!("nothing to delete for the {slot} secret of {id}: {err:#}");
            return Ok(());
        }
        let Some(entry) = Self::entry(id, slot)? else {
            return Ok(());
        };
        match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(err) => Err(anyhow!(
                "failed to delete the {slot} keychain entry for {id}: {err}"
            )),
        }
    }

    /// Delete every secret belonging to the profile `id`, the slots of the
    /// jump hosts `jumps` included.
    ///
    /// Called when a profile is removed: leaving a password behind for an id
    /// nothing references any more is a leak the user cannot see, let alone
    /// clean up.
    ///
    /// # Errors
    ///
    /// Fails when a working keychain refuses one of the deletions.
    pub fn delete_all(id: Uuid, jumps: impl IntoIterator<Item = Uuid>) -> Result<()> {
        Self::delete(id, SecretSlot::Connection)?;
        Self::delete(id, SecretSlot::Tunnel)?;
        for hop in jumps {
            Self::delete(id, SecretSlot::Jump(hop))?;
        }
        Ok(())
    }
}

/// Save `secret` in `entry`, creating the default keyring first when the
/// Secret Service has none.
fn store_password(entry: &Entry, secret: &str) -> Result<()> {
    match entry.set_password(secret) {
        Err(err) if lacks_default_keyring(&err) => {
            create_default_keyring()?;
            Ok(entry.set_password(secret)?)
        }
        result => Ok(result?),
    }
}

/// Whether `err` is the Secret Service answering that it has no default
/// keyring: `keyring` looks the default collection up by its alias before every
/// write, and an alias that names nothing comes back as `NoResult`.
#[cfg(target_os = "linux")]
fn lacks_default_keyring(err: &KeyringError) -> bool {
    match err {
        KeyringError::NoStorageAccess(inner) => matches!(
            inner.downcast_ref::<secret_service::Error>(),
            Some(secret_service::Error::NoResult)
        ),
        _ => false,
    }
}

/// Only the freedesktop Secret Service has keyrings to be missing.
#[cfg(not(target_os = "linux"))]
fn lacks_default_keyring(_err: &KeyringError) -> bool {
    false
}

/// Label of the keyring [`create_default_keyring`] creates: the name libsecret
/// gives the one it creates in the same situation.
#[cfg(target_os = "linux")]
const DEFAULT_KEYRING_LABEL: &str = "Default keyring";

/// Create the Secret Service's default keyring.
///
/// The service asks for the new keyring's password in a prompt of its own, and
/// this waits for it, as a write into a locked keyring already waits for the
/// unlock prompt. Nothing is created when a default keyring turned up in the
/// meantime.
#[cfg(target_os = "linux")]
fn create_default_keyring() -> Result<()> {
    use secret_service::{EncryptionType, Error as ServiceError, blocking::SecretService};

    let service = SecretService::connect(EncryptionType::Dh)
        .map_err(|err| anyhow!("failed to reach the Secret Service: {err}"))?;
    match service.get_default_collection() {
        Ok(_) => return Ok(()),
        Err(ServiceError::NoResult) => {}
        Err(err) => return Err(anyhow!("failed to look up the default keyring: {err}")),
    }
    service
        .create_collection(DEFAULT_KEYRING_LABEL, "default")
        .map_err(|err| match err {
            ServiceError::Prompt => {
                anyhow!("the Secret Service has no default keyring, and creating one was canceled")
            }
            err => {
                anyhow!("the Secret Service has no default keyring, and creating one failed: {err}")
            }
        })?;
    log::info!("created the default keyring, which the Secret Service did not have");
    Ok(())
}

/// Never reached: see the other [`lacks_default_keyring`].
#[cfg(not(target_os = "linux"))]
fn create_default_keyring() -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_default_keyring_is_told_apart_from_other_failures() {
        let missing = KeyringError::NoStorageAccess(Box::new(secret_service::Error::NoResult));
        // What a save reported on a desktop without a default keyring.
        assert_eq!(
            missing.to_string(),
            "Couldn't access platform storage: SS error: result not returned from SS API"
        );
        assert!(lacks_default_keyring(&missing));

        let locked = KeyringError::NoStorageAccess(Box::new(secret_service::Error::Locked));
        assert!(!lacks_default_keyring(&locked));
        assert!(!lacks_default_keyring(&KeyringError::NoEntry));
    }

    #[test]
    fn the_service_namespace_is_the_app_name() {
        // The architecture document spells the keychain key `rudbman:<id>`.
        assert_eq!(SERVICE, "rudbman");
    }

    #[test]
    fn the_two_slots_of_a_profile_get_distinct_accounts() {
        let id = Uuid::new_v4();
        let connection = SecretSlot::Connection.account(id);
        let tunnel = SecretSlot::Tunnel.account(id);

        assert_eq!(connection, id.to_string());
        assert_eq!(tunnel, format!("{id}:tunnel"));
        assert_ne!(connection, tunnel);
    }

    #[test]
    fn each_jump_host_gets_an_account_of_its_own() {
        let id = Uuid::new_v4();
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let account = SecretSlot::Jump(first).account(id);
        assert_eq!(account, format!("{id}:jump:{first}"));
        assert_ne!(account, SecretSlot::Jump(second).account(id));
        assert_ne!(account, SecretSlot::Tunnel.account(id));
        // Another profile with the same hop — a duplicate — keeps its own.
        assert_ne!(account, SecretSlot::Jump(first).account(Uuid::new_v4()));
    }

    #[test]
    fn accounts_of_different_profiles_never_collide() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        assert_ne!(
            SecretSlot::Connection.account(a),
            SecretSlot::Connection.account(b)
        );
        // A profile's tunnel account must not be another profile's connection
        // account, which the `:tunnel` suffix guarantees since a UUID cannot
        // contain a colon.
        assert!(!SecretSlot::Connection.account(a).contains(':'));
    }

    #[test]
    fn slots_name_themselves_for_error_messages() {
        assert_eq!(SecretSlot::Connection.to_string(), "connection");
        assert_eq!(SecretSlot::Tunnel.to_string(), "tunnel");
        assert_eq!(SecretSlot::Jump(Uuid::nil()).to_string(), "jump host");
    }

    #[test]
    #[ignore = "touches the real OS keychain"]
    fn init_is_idempotent() {
        // Installing the store may legitimately fail (headless CI), but the
        // answer must be stable across calls and must never panic.
        let first = init().is_ok();
        let second = init().is_ok();
        assert_eq!(first, second);
    }

    #[test]
    #[ignore = "touches the real OS keychain"]
    fn get_of_unknown_id_is_none() {
        // On a machine with no keychain this exercises the degraded path; with
        // one, it exercises the `NoEntry` path. Either way: `Ok(None)`.
        let id = Uuid::new_v4();
        assert_eq!(
            SecretStore::get(id, SecretSlot::Connection).expect("get must not fail"),
            None
        );
        assert_eq!(
            SecretStore::get(id, SecretSlot::Tunnel).expect("get must not fail"),
            None
        );
    }

    #[test]
    #[ignore = "touches the real OS keychain"]
    fn set_get_delete_round_trip() {
        init().expect("credential store");
        let id = Uuid::new_v4();

        SecretStore::set(id, SecretSlot::Connection, "hunter2").expect("set");
        SecretStore::set(id, SecretSlot::Tunnel, "passphrase").expect("set tunnel");
        let hop = Uuid::new_v4();
        SecretStore::set(id, SecretSlot::Jump(hop), "jump").expect("set jump");

        assert_eq!(
            SecretStore::get(id, SecretSlot::Connection).expect("get"),
            Some("hunter2".into())
        );
        assert_eq!(
            SecretStore::get(id, SecretSlot::Tunnel).expect("get tunnel"),
            Some("passphrase".into()),
            "the two slots must not overwrite each other"
        );

        SecretStore::set(id, SecretSlot::Connection, "hunter3").expect("overwrite");
        assert_eq!(
            SecretStore::get(id, SecretSlot::Connection).expect("get"),
            Some("hunter3".into())
        );

        SecretStore::delete_all(id, [hop]).expect("delete all");
        assert_eq!(
            SecretStore::get(id, SecretSlot::Jump(hop)).expect("get deleted"),
            None
        );
        assert_eq!(
            SecretStore::get(id, SecretSlot::Connection).expect("get deleted"),
            None
        );
        assert_eq!(
            SecretStore::get(id, SecretSlot::Tunnel).expect("get deleted"),
            None
        );
    }

    #[test]
    #[ignore = "touches the real OS keychain"]
    fn delete_missing_entry_is_ok() {
        init().expect("credential store");
        SecretStore::delete_all(Uuid::new_v4(), [Uuid::new_v4()])
            .expect("delete of missing entries must succeed");
    }
}
