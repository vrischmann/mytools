use crate::PasswordType;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroize;

#[derive(Deserialize, Serialize)]
pub(crate) struct Window {
    expires_at: Duration,
    vault: String,
    become_password: String,
}

impl Window {
    pub(crate) fn new(seconds: u32, vault: String, become_password: String) -> Result<Self> {
        let expires_at = now()? + Duration::from_secs(u64::from(seconds));
        Ok(Self {
            expires_at,
            vault,
            become_password,
        })
    }

    pub(crate) fn remaining(&self) -> Result<Duration> {
        Ok(self.expires_at.saturating_sub(now()?))
    }

    pub(crate) fn expiry(&self) -> Duration {
        self.expires_at
    }

    pub(crate) fn password(&self, password_type: PasswordType) -> &str {
        match password_type {
            PasswordType::Vault => &self.vault,
            PasswordType::Become => &self.become_password,
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.vault.zeroize();
        self.become_password.zeroize();
    }
}

fn now() -> Result<Duration> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the Unix epoch")
}
