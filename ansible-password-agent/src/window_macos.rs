use crate::{PasswordType, Window};
use anyhow::{anyhow, bail, Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

const SOCKET_NAME: &str = "ansible-password-agent.sock";
const MAX_MESSAGE_BYTES: u64 = 64 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize)]
enum Request {
    Arm(Window),
    Status,
    GetVault,
    GetBecome,
    Clear,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Ok,
    Inactive,
    ExpiresAt(Duration),
    Password(String),
    Error,
}

pub(crate) fn service_is_ready() -> Result<bool> {
    match request(&Request::Status)? {
        Some(Reply::Inactive | Reply::ExpiresAt(_)) => Ok(true),
        None => Ok(false),
        _ => bail!("the password cache returned an unexpected status"),
    }
}

pub(crate) fn require_service() -> Result<()> {
    if !service_is_ready()? {
        bail!("macOS password cache service is unavailable; run ansible-password-agent install-launch-agent");
    }
    Ok(())
}

pub(crate) fn arm(window: &Window) -> Result<()> {
    #[derive(Serialize)]
    enum ArmRequest<'a> {
        Arm(&'a Window),
    }
    let reply = request(&ArmRequest::Arm(window))?
        .context("macOS password cache service is unavailable; run ansible-password-agent install-launch-agent")?;
    match reply {
        Reply::Ok => Ok(()),
        _ => bail!("the password cache could not be armed"),
    }
}

pub(crate) fn status() -> Result<Option<Duration>> {
    match request(&Request::Status)? {
        Some(Reply::ExpiresAt(expires_at)) => Ok(Some(expires_at)),
        None | Some(Reply::Inactive) => Ok(None),
        _ => bail!("the password cache returned an unexpected status"),
    }
}

pub(crate) fn get(password_type: PasswordType) -> Result<Option<String>> {
    let kind = match password_type {
        PasswordType::Vault => Request::GetVault,
        PasswordType::Become => Request::GetBecome,
    };
    match request(&kind)? {
        Some(Reply::Password(secret)) => Ok(Some(secret)),
        None | Some(Reply::Inactive) => Ok(None),
        _ => bail!("the password cache returned an unexpected response"),
    }
}

pub(crate) fn clear() -> Result<()> {
    match request(&Request::Clear)? {
        None | Some(Reply::Ok) => Ok(()),
        _ => bail!("the password cache could not be cleared"),
    }
}

fn socket_path() -> Result<PathBuf> {
    let output = Command::new("/usr/bin/getconf")
        .arg("DARWIN_USER_TEMP_DIR")
        .output()
        .context("could not locate the macOS user runtime directory")?;
    if !output.status.success() {
        bail!("could not locate the macOS user runtime directory");
    }
    let value = std::str::from_utf8(&output.stdout)
        .context("the macOS user runtime directory is not UTF-8")?;
    let directory = PathBuf::from(value.trim_end_matches(['\r', '\n']));
    if !directory.is_absolute() {
        bail!("macOS returned an invalid user runtime directory");
    }
    let metadata = directory.metadata()?;
    // SAFETY: geteuid takes no arguments and has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        bail!("the macOS user runtime directory must be private to the current user");
    }
    Ok(directory.join(SOCKET_NAME))
}

fn request(message: &impl Serialize) -> Result<Option<Reply>> {
    let path = socket_path()?;
    let mut socket = match UnixStream::connect(&path) {
        Ok(socket) => socket,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("could not connect to the macOS password cache"),
    };
    configure_socket(&socket)?;
    write_message(&mut socket, message)?;
    socket.shutdown(Shutdown::Write)?;
    read_message(socket).map(Some)
}

fn configure_socket(socket: &UnixStream) -> io::Result<()> {
    socket.set_nonblocking(false)?;

    socket.set_read_timeout(Some(IO_TIMEOUT))?;
    socket.set_write_timeout(Some(IO_TIMEOUT))
}

fn read_message<T: DeserializeOwned>(socket: UnixStream) -> Result<T> {
    let mut bytes = Vec::new();
    socket
        .take(MAX_MESSAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("could not read from the password cache socket")?;
    if bytes.len() as u64 > MAX_MESSAGE_BYTES {
        bail!("password cache message is too large");
    }
    // A JSON parse error may include snippets of a secret.
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid password cache message"))
}

fn write_message(socket: &mut UnixStream, message: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(message)
        .map_err(|_| anyhow!("could not encode password cache message"))?;
    if bytes.len() as u64 > MAX_MESSAGE_BYTES {
        bail!("password cache message is too large");
    }
    socket.write_all(&bytes)?;
    Ok(())
}

pub(crate) fn serve() -> Result<()> {
    let listener = bind_listener()?;
    listener.set_nonblocking(true)?;
    let mut window = None;

    loop {
        expire(&mut window)?;
        let remaining = window.as_ref().map(Window::remaining).transpose()?;
        if !wait_for_client(&listener, remaining)? {
            continue;
        }
        match listener.accept() {
            Ok((socket, _)) => {
                // A failed or disconnected client must not reset the cache.
                let _ = handle_client(socket, &mut window);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error).context("could not accept a password cache request"),
        }
    }
}

fn wait_for_client(listener: &UnixListener, remaining: Option<Duration>) -> io::Result<bool> {
    let timeout = remaining.map_or(-1, |remaining| remaining.as_millis().clamp(1, 1000) as i32);
    let mut poll_fd = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll_fd is one initialized descriptor and lives until poll returns.
    let ready = unsafe { libc::poll(&mut poll_fd, 1, timeout) };
    if ready >= 0 {
        return Ok(ready > 0);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::Interrupted {
        return Ok(false);
    }
    Err(error)
}

fn handle_client(mut socket: UnixStream, window: &mut Option<Window>) -> Result<()> {
    configure_socket(&socket)?;
    let message = read_message(socket.try_clone()?)?;
    let reply = respond(window, message)?;
    write_message(&mut socket, &reply)
}

fn expire(window: &mut Option<Window>) -> Result<()> {
    if let Some(active) = window {
        if active.remaining()?.is_zero() {
            *window = None;
        }
    }
    Ok(())
}

fn respond(window: &mut Option<Window>, request: Request) -> Result<Reply> {
    expire(window)?;
    if let Request::Arm(candidate) = request {
        if candidate.remaining()?.is_zero() {
            return Ok(Reply::Error);
        }
        *window = Some(candidate);
        return Ok(Reply::Ok);
    }
    if matches!(request, Request::Clear) {
        *window = None;
        return Ok(Reply::Ok);
    }
    let Some(active) = window else {
        return Ok(Reply::Inactive);
    };
    Ok(match request {
        Request::Status => Reply::ExpiresAt(active.expiry()),
        Request::GetVault => Reply::Password(active.password(PasswordType::Vault).to_owned()),
        Request::GetBecome => Reply::Password(active.password(PasswordType::Become).to_owned()),
        _ => unreachable!("cache updates have already been handled"),
    })
}

fn bind_listener() -> Result<UnixListener> {
    let path = socket_path()?;
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            let metadata = path.symlink_metadata()?;
            if !metadata.file_type().is_socket()
                || !matches!(UnixStream::connect(&path), Err(error) if error.kind() == io::ErrorKind::ConnectionRefused)
            {
                return Err(error).context("macOS password cache socket is already in use");
            }
            // launchd may restart the service after it exits. Its old socket
            // remains visible but refuses connections until we bind again.
            std::fs::remove_file(&path)?;
            UnixListener::bind(&path)?
        }
        Err(error) => return Err(error).context("could not bind the macOS password cache socket"),
    };
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responds_over_a_socket_and_returns_only_the_requested_password() {
        let (mut client, server) = UnixStream::pair().unwrap();
        let mut state =
            Some(Window::new(30, "fixture-vault".into(), "fixture-sudo".into()).unwrap());
        write_message(&mut client, &Request::GetVault).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        handle_client(server, &mut state).unwrap();
        let reply = read_message(client).unwrap();
        assert!(matches!(reply, Reply::Password(value) if value == "fixture-vault"));
    }

    #[test]
    fn reports_status_without_passwords_and_clears_the_pair() {
        let value = Window::new(30, "fixture-vault".into(), "fixture-sudo".into()).unwrap();
        let expected = value.expiry();
        let mut state = None;
        assert!(matches!(
            respond(&mut state, Request::Arm(value)).unwrap(),
            Reply::Ok
        ));
        assert!(
            matches!(respond(&mut state, Request::Status).unwrap(), Reply::ExpiresAt(value) if value == expected)
        );
        assert!(matches!(
            respond(&mut state, Request::Clear).unwrap(),
            Reply::Ok
        ));
        assert!(matches!(
            respond(&mut state, Request::GetBecome).unwrap(),
            Reply::Inactive
        ));
    }

    #[test]
    fn an_expired_window_is_removed_before_serving_a_request() {
        let mut state =
            Some(Window::new(0, "fixture-vault".into(), "fixture-sudo".into()).unwrap());
        assert!(matches!(
            respond(&mut state, Request::GetVault).unwrap(),
            Reply::Inactive
        ));
        assert!(state.is_none());
    }
}
