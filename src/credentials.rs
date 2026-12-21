use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::CliError;

const KEYRING_SERVICE: &str = "dataforstartups-cli";
const KEYRING_USER: &str = "default";

pub const ENV_DFS_TOKEN: &str = "DFS_TOKEN";
pub const ENV_DATAFORSTARTUPS_TOKEN: &str = "DATAFORSTARTUPS_TOKEN";
pub const ENV_CREDENTIALS_FILE: &str = "DFS_CREDENTIALS_FILE";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredCredentials {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

impl StoredCredentials {
    pub fn is_expired(&self) -> bool {
        match self.expires_at {
            Some(exp) => now_unix_secs() >= exp,
            None => false,
        }
    }
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub trait CredentialStore: Send + Sync {
    fn get(&self) -> Result<Option<StoredCredentials>, CliError>;
    fn set(&self, creds: &StoredCredentials) -> Result<(), CliError>;
    fn delete(&self) -> Result<bool, CliError>;
}

pub struct SystemKeyringStore;

impl SystemKeyringStore {
    fn entry() -> Result<keyring::Entry, CliError> {
        keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).map_err(|e| CliError::CredentialStore {
            message: format!("failed to access system credential store: {e}"),
        })
    }
}

impl CredentialStore for SystemKeyringStore {
    fn get(&self) -> Result<Option<StoredCredentials>, CliError> {
        let entry = Self::entry()?;
        match entry.get_password() {
            Ok(raw) => {
                let creds: StoredCredentials =
                    serde_json::from_str(&raw).map_err(|e| CliError::CredentialStore {
                        message: format!("stored credentials are corrupted: {e}"),
                    })?;
                Ok(Some(creds))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(CliError::CredentialStore {
                message: format!("failed to read from system credential store: {e}"),
            }),
        }
    }

    fn set(&self, creds: &StoredCredentials) -> Result<(), CliError> {
        let entry = Self::entry()?;
        let serialized = serde_json::to_string(creds)?;
        entry
            .set_password(&serialized)
            .map_err(|e| CliError::CredentialStore {
                message: format!("failed to save credentials to system credential store: {e}"),
            })
    }

    fn delete(&self) -> Result<bool, CliError> {
        let entry = Self::entry()?;
        match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(CliError::CredentialStore {
                message: format!("failed to remove credentials from system credential store: {e}"),
            }),
        }
    }
}

pub struct FileCredentialStore {
    path: PathBuf,
}

impl FileCredentialStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl CredentialStore for FileCredentialStore {
    fn get(&self) -> Result<Option<StoredCredentials>, CliError> {
        if !self.path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&self.path).map_err(|e| CliError::CredentialStore {
            message: format!("failed to read credentials file: {e}"),
        })?;
        let creds: StoredCredentials =
            serde_json::from_str(&raw).map_err(|e| CliError::CredentialStore {
                message: format!("credentials file is corrupted: {e}"),
            })?;
        Ok(Some(creds))
    }

    fn set(&self, creds: &StoredCredentials) -> Result<(), CliError> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| CliError::CredentialStore {
                    message: format!("failed to create credentials directory: {e}"),
                })?;
            }
        }
        let serialized = serde_json::to_string(creds)?;
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&self.path)
                .map_err(|e| CliError::CredentialStore {
                    message: format!("failed to open credentials file: {e}"),
                })?;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| CliError::CredentialStore {
                    message: format!("failed to restrict credentials file permissions: {e}"),
                })?;
            file.set_len(0).map_err(|e| CliError::CredentialStore {
                message: format!("failed to truncate credentials file: {e}"),
            })?;
            file.write_all(serialized.as_bytes())
                .map_err(|e| CliError::CredentialStore {
                    message: format!("failed to write credentials file: {e}"),
                })?;
        }
        #[cfg(not(unix))]
        {
            fs::write(&self.path, serialized).map_err(|e| CliError::CredentialStore {
                message: format!("failed to write credentials file: {e}"),
            })?;
        }
        Ok(())
    }

    fn delete(&self) -> Result<bool, CliError> {
        if !self.path.exists() {
            return Ok(false);
        }
        fs::remove_file(&self.path).map_err(|e| CliError::CredentialStore {
            message: format!("failed to delete credentials file: {e}"),
        })?;
        Ok(true)
    }
}

pub fn default_store() -> Box<dyn CredentialStore> {
    if let Ok(path) = env::var(ENV_CREDENTIALS_FILE) {
        if !path.trim().is_empty() {
            return Box::new(FileCredentialStore::new(PathBuf::from(path)));
        }
    }
    Box::new(SystemKeyringStore)
}

/// Resolves an access token from environment variables first (for automation),
/// falling back to the system credential store.
pub fn resolve_access_token(store: &dyn CredentialStore) -> Result<String, CliError> {
    for var in [ENV_DFS_TOKEN, ENV_DATAFORSTARTUPS_TOKEN] {
        if let Ok(val) = env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
    }

    match store.get()? {
        Some(creds) => {
            if creds.is_expired() {
                return Err(CliError::Unauthorized {
                    message: "stored credentials have expired".to_string(),
                });
            }
            Ok(creds.access_token)
        }
        None => Err(CliError::Unauthorized {
            message: "no credentials found".to_string(),
        }),
    }
}
