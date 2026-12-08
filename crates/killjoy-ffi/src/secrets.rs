//! Bridges [`killjoy_store::SecretStore`] to Kotlin/Swift through a UniFFI
//! callback interface so device keys, the account secret and stream private
//! keys can live in an OS keystore (such as Android Keystore) instead of the
//! SQLite database.

use std::sync::Arc;

use killjoy_store::{SecretStore, StoreError};

/// Error returned by a host [`SecretStoreCallback`] implementation.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum SecretStoreError {
    #[error("{message}")]
    Failed { message: String },
}

/// Implemented by Kotlin (or Swift) to keep sensitive key bytes outside
/// SQLite, for example wrapped by an AES-GCM key in the Android Keystore.
#[uniffi::export(callback_interface)]
pub trait SecretStoreCallback: Send + Sync {
    fn get(&self, key: String) -> Result<Option<Vec<u8>>, SecretStoreError>;
    fn set(&self, key: String, value: Vec<u8>) -> Result<(), SecretStoreError>;
    fn delete(&self, key: String) -> Result<(), SecretStoreError>;
}

pub(crate) struct CallbackSecretStore {
    callback: Arc<dyn SecretStoreCallback>,
}

impl CallbackSecretStore {
    pub fn new(callback: Arc<dyn SecretStoreCallback>) -> Arc<Self> {
        Arc::new(Self { callback })
    }
}

impl SecretStore for CallbackSecretStore {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.callback
            .get(key.to_owned())
            .map_err(|error| StoreError::Secret(error.to_string()))
    }

    fn set(&self, key: &str, value: &[u8]) -> Result<(), StoreError> {
        self.callback
            .set(key.to_owned(), value.to_vec())
            .map_err(|error| StoreError::Secret(error.to_string()))
    }

    fn delete(&self, key: &str) -> Result<(), StoreError> {
        self.callback
            .delete(key.to_owned())
            .map_err(|error| StoreError::Secret(error.to_string()))
    }
}
