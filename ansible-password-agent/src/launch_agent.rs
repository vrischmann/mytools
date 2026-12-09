use anyhow::{bail, Context, Result};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const LABEL: &str = "fr.rischmann.ansible-password-agent";

pub(crate) fn install() -> Result<()> {
    // SAFETY: geteuid takes no arguments and has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if uid == 0 {
        bail!("run install-launch-agent as your regular macOS user, without sudo");
    }

    let domain = format!("gui/{uid}");
    if !launchd_has(&domain)? {
        bail!(
            "no graphical login for this user; log in to macOS and run install-launch-agent again"
        );
    }

    let home = std::env::home_dir()
        .filter(|home| home.is_absolute())
        .context("could not find your home directory")?;
    let directory = home.join("Library/LaunchAgents");
    let path = directory.join(format!("{LABEL}.plist"));
    let plist = property_list()?;
    fs::create_dir_all(&directory)
        .with_context(|| format!("could not create {}", directory.display()))?;
    let changed = write_plist(&path, plist.as_bytes())
        .with_context(|| format!("could not install {}", path.display()))?;

    let service = format!("{domain}/{LABEL}");
    let already_loaded = launchd_has(&service)?;
    if !already_loaded {
        let output = Command::new("/bin/launchctl")
            .args(["bootstrap", &domain])
            .arg(&path)
            .output()
            .context("could not run launchctl bootstrap")?;
        // Another installer may have registered the service at the same time.
        if !launchd_has(&service)? {
            require_success(
                output,
                "wrote the plist but could not register the LaunchAgent",
            )?;
            bail!("wrote the plist but launchd did not register the LaunchAgent");
        }
    }

    wait_for_cache()?;
    match (already_loaded, changed) {
        (false, _) => println!("Installed and registered {}.", path.display()),
        (true, true) => println!(
            "Updated {}. The new configuration takes effect at your next login.",
            path.display()
        ),
        (true, false) => println!(
            "LaunchAgent is already installed and registered at {}.",
            path.display()
        ),
    }
    Ok(())
}

fn wait_for_cache() -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ready = crate::cache::service_is_ready();
        if matches!(ready, Ok(true)) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let message = "the LaunchAgent is registered but its password cache is unavailable";
            ready.context(message)?;
            bail!(message);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn launchd_has(target: &str) -> Result<bool> {
    Ok(Command::new("/bin/launchctl")
        .args(["print", target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("could not run launchctl print")?
        .success())
}

fn write_plist(path: &Path, contents: &[u8]) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            if fs::read(path)? == contents {
                return Ok(false);
            }
        }
        Ok(_) => bail!("expected a regular plist file at {}", path.display()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let temporary = path.with_file_name(format!(".{LABEL}.{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(contents)?;
        file.sync_all()?;
        let output = Command::new("/usr/bin/plutil")
            .args(["-lint", "--"])
            .arg(&temporary)
            .output()
            .context("could not run plutil")?;
        require_success(output, "LaunchAgent plist validation failed")?;
        fs::rename(&temporary, path)?;
        Ok(true)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn require_success(output: Output, message: &str) -> Result<()> {
    if !output.status.success() {
        bail!(
            "{message} ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn property_list() -> Result<String> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let executable = executable
        .to_str()
        .context("LaunchAgent path is not UTF-8")?
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{executable}</string>
    <string>serve</string>
  </array>
  <key>KeepAlive</key>
  <true/>
</dict>
</plist>
"#
    ))
}
