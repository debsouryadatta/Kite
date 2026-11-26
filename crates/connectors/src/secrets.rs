//! Where MCP bearer tokens live. Production uses the macOS Keychain (generic passwords,
//! service [`KEYCHAIN_SERVICE`], account = the MCP entry name); tests use [`MemorySecrets`].

use std::collections::HashMap;
use std::sync::Mutex;

/// Keychain service name for Kite's MCP tokens.
pub const KEYCHAIN_SERVICE: &str = "Kite MCP token";

pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> anyhow::Result<Option<String>>;
    fn set(&self, account: &str, secret: &str) -> anyhow::Result<()>;
    /// Ok even if nothing was stored.
    fn delete(&self, account: &str) -> anyhow::Result<()>;
}

/// macOS Keychain through Security.framework (no secret ever touches argv or disk files).
#[derive(Debug, Clone)]
pub struct Keychain {
    service: String,
}

impl Keychain {
    pub fn new(service: &str) -> Self {
        Self { service: service.to_owned() }
    }
}

impl Default for Keychain {
    fn default() -> Self {
        Self::new(KEYCHAIN_SERVICE)
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    /// errSecItemNotFound
    const NOT_FOUND: i32 = -25300;

    impl super::SecretStore for super::Keychain {
        fn get(&self, account: &str) -> anyhow::Result<Option<String>> {
            match get_generic_password(&self.service, account) {
                Ok(bytes) => Ok(Some(String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("keychain item is not UTF-8"))?)),
                Err(e) if e.code() == NOT_FOUND => Ok(None),
                Err(e) => Err(anyhow::anyhow!("keychain read failed ({})", e.code())),
            }
        }
        fn set(&self, account: &str, secret: &str) -> anyhow::Result<()> {
            set_generic_password(&self.service, account, secret.as_bytes())
                .map_err(|e| anyhow::anyhow!("keychain write failed ({})", e.code()))
        }
        fn delete(&self, account: &str) -> anyhow::Result<()> {
            match delete_generic_password(&self.service, account) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == NOT_FOUND => Ok(()),
                Err(e) => Err(anyhow::anyhow!("keychain delete failed ({})", e.code())),
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl SecretStore for Keychain {
    fn get(&self, _: &str) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
    fn set(&self, _: &str, _: &str) -> anyhow::Result<()> {
        anyhow::bail!("no keychain on this platform")
    }
    fn delete(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

/// In-memory secrets (tests, previews).
#[derive(Debug, Default)]
pub struct MemorySecrets {
    map: Mutex<HashMap<String, String>>,
}

impl SecretStore for MemorySecrets {
    fn get(&self, account: &str) -> anyhow::Result<Option<String>> {
        Ok(self.map.lock().unwrap_or_else(|p| p.into_inner()).get(account).cloned())
    }
    fn set(&self, account: &str, secret: &str) -> anyhow::Result<()> {
        self.map.lock().unwrap_or_else(|p| p.into_inner()).insert(account.to_owned(), secret.to_owned());
        Ok(())
    }
    fn delete(&self, account: &str) -> anyhow::Result<()> {
        self.map.lock().unwrap_or_else(|p| p.into_inner()).remove(account);
        Ok(())
    }
}
