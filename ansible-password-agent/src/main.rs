use ansible_password_agent::password_type::PasswordType;
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::io::Read;
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "macos")]
mod launch_agent;
mod window;
use window::Window;

#[cfg(target_os = "linux")]
#[path = "window_linux.rs"]
mod cache;
#[cfg(target_os = "macos")]
#[path = "window_macos.rs"]
mod cache;

const DEFAULT_WINDOW_SECONDS: u32 = 8 * 60 * 60;
const OP_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_PASSWORD_BYTES: u64 = 4096;
const CACHE_MISS: &str =
    "no active Ansible password cache; run ansible-password-agent arm locally in the login session that will use the cache";

/// Provide Ansible passwords from 1Password or a prepared local cache.
#[derive(Parser)]
#[command(version, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Type of password to retrieve.
    #[arg(long, default_value = "vault")]
    r#type: PasswordType,

    /// Fetch the requested password from 1Password again.
    #[arg(long, conflicts_with = "cache_only")]
    refresh: bool,

    /// Use the prepared cache and fail immediately if it is unavailable.
    #[arg(long)]
    cache_only: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Fetch both passwords and cache them until a fixed deadline.
    Arm {
        /// Lifetime in seconds, starting after both 1Password reads succeed.
        #[arg(long, default_value_t = DEFAULT_WINDOW_SECONDS, value_parser = clap::value_parser!(u32).range(1..))]
        seconds: u32,
    },
    /// Show the expiry time as Unix seconds, or fail if the cache is inactive.
    Status,
    /// Clear the prepared cache.
    Clear,
    /// Install and register the cache service for the current macOS user.
    #[cfg(target_os = "macos")]
    InstallLaunchAgent,
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    Serve,
}

fn fetch_from_op(password_type: PasswordType) -> Result<String> {
    let mut child = std::process::Command::new("op")
        .args([
            "read",
            "--account",
            "my.1password.eu",
            password_type.op_secret(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("could not run 1Password CLI for {}", password_type.as_key()))?;

    let deadline = Instant::now() + OP_TIMEOUT;
    let stdout = child.stdout.take().expect("1Password stdout was piped");
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take(MAX_PASSWORD_BYTES + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = sender.send(result);
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                result.context("could not wait for 1Password")?;
                bail!("1Password read for {} timed out", password_type.as_key());
            }
        }
    };
    if !status.success() {
        bail!(
            "1Password read for {} failed ({})",
            password_type.as_key(),
            status
        );
    }

    let bytes = receiver
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .context("timed out reading the 1Password response")?
        .context("could not read the 1Password response")?;
    if bytes.len() as u64 > MAX_PASSWORD_BYTES {
        bail!("1Password returned an oversized password");
    }
    let mut secret = String::from_utf8(bytes)
        .map_err(|_| anyhow::anyhow!("1Password returned an invalid password"))?;
    secret.truncate(secret.trim_end_matches(['\r', '\n']).len());
    if secret.is_empty() {
        bail!(
            "1Password returned an empty {} password",
            password_type.as_key()
        );
    }

    Ok(secret)
}

fn get_password(cli: Cli) -> Result<()> {
    if !cli.refresh {
        match cache::get(cli.r#type) {
            Ok(Some(secret)) => {
                print!("{secret}");
                return Ok(());
            }
            Ok(None) if cli.cache_only => bail!(CACHE_MISS),
            Err(error) if cli.cache_only => return Err(error),
            _ => {}
        }
    }

    #[cfg(target_os = "linux")]
    {
        use ansible_password_agent::backend::LinuxBackend;
        let key = cli.r#type.as_key();
        if !cli.refresh {
            if let Some(secret) = LinuxBackend::get(key)? {
                print!("{secret}");
                return Ok(());
            }
        }
        let secret = fetch_from_op(cli.r#type)?;
        if cli.refresh {
            cache::clear()?;
        }
        LinuxBackend::set(key, &secret)?;
        print!("{secret}");
    }
    #[cfg(target_os = "macos")]
    {
        let secret = fetch_from_op(cli.r#type)?;
        if cli.refresh {
            cache::clear()?;
        }
        print!("{secret}");
    }
    Ok(())
}

fn show_expiry(expiry: Duration) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let remaining = expiry.saturating_sub(now).as_secs();
    println!(
        "Ansible password cache is ready for {}h {}m {}s (expires at Unix time {}).",
        remaining / 3600,
        remaining / 60 % 60,
        remaining % 60,
        expiry.as_secs()
    );
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Arm { seconds }) => {
            #[cfg(target_os = "macos")]
            cache::require_service()?;
            let vault = fetch_from_op(PasswordType::Vault)?;
            let become_password = fetch_from_op(PasswordType::Become)?;
            let window = Window::new(seconds, vault, become_password)?;
            cache::arm(&window)?;
            show_expiry(window.expiry());
        }
        Some(Command::Status) => match cache::status()? {
            Some(expiry) => show_expiry(expiry),
            None => bail!(CACHE_MISS),
        },
        Some(Command::Clear) => cache::clear()?,
        #[cfg(target_os = "macos")]
        Some(Command::InstallLaunchAgent) => launch_agent::install()?,
        #[cfg(target_os = "macos")]
        Some(Command::Serve) => cache::serve()?,
        None => get_password(cli)?,
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}
