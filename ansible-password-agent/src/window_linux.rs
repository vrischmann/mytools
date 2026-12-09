use crate::{PasswordType, Window};
use anyhow::{bail, Context, Result};
use linux_keyutils::{Key, KeyError, KeyRing, KeyRingIdentifier};
use std::time::Duration;

const KEY: &str = "ansible-password-agent:remote-window";

pub(crate) fn arm(window: &Window) -> Result<()> {
    let payload = serde_json::to_vec(window).context("could not encode the password cache")?;
    let remaining = window.remaining()?;
    if remaining.is_zero() {
        bail!("the password cache already expired");
    }

    let session = session()?;
    let staging = KeyRing::from_special_id(KeyRingIdentifier::Thread, true)
        .context("could not open a temporary keyring")?;
    let key = staging
        .add_key(KEY, &payload)
        .context("could not store the password cache in the temporary keyring")?;

    // Set the kernel expiry before publishing the entry. Linking replaces
    // the previous entry atomically, including when two clients arm at once.
    let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
    key.set_timeout(seconds as usize)
        .context("could not set the kernel expiry of the password cache")?;
    session
        .link_key(key)
        .context("could not publish the password cache in the session keyring")
}

pub(crate) fn status() -> Result<Option<Duration>> {
    Ok(read()?.map(|window| window.expiry()))
}

pub(crate) fn get(password_type: PasswordType) -> Result<Option<String>> {
    Ok(read()?.map(|window| window.password(password_type).to_owned()))
}

pub(crate) fn clear() -> Result<()> {
    if let Some(key) = find()? {
        match key.revoke() {
            Ok(()) | Err(KeyError::KeyRevoked | KeyError::KeyExpired) => {}
            Err(error) => return Err(error).context("could not clear the password cache"),
        }
    }
    Ok(())
}

fn session() -> Result<KeyRing> {
    KeyRing::from_special_id(KeyRingIdentifier::Session, true)
        .context("could not open the Linux session keyring (@s)")
}

fn find() -> Result<Option<Key>> {
    match session()?.search(KEY) {
        Ok(key) => Ok(Some(key)),
        Err(error) if is_miss(&error) => Ok(None),
        Err(error) => Err(error).context("could not look up the password cache"),
    }
}

fn read() -> Result<Option<Window>> {
    let Some(key) = find()? else {
        return Ok(None);
    };
    let payload = match key.read_to_vec() {
        Ok(payload) => payload,
        Err(error) if is_miss(&error) => return Ok(None),
        Err(error) => return Err(error).context("could not read the password cache"),
    };
    let window: Window = serde_json::from_slice(&payload)
        .map_err(|_| anyhow::anyhow!("could not decode the password cache"))?;
    Ok((!window.remaining()?.is_zero()).then_some(window))
}

fn is_miss(error: &KeyError) -> bool {
    matches!(
        error,
        KeyError::KeyDoesNotExist | KeyError::KeyExpired | KeyError::KeyRevoked
    )
}
