//! One existing bounded interactive profile owner, shared by development and
//! registered installed-profile maintenance. Callers supply already held host
//! and browser leases after their separate root/target/package admission.
#![cfg(windows)]
use crate::development_runtime::{plain, write_json_new};
use crate::{Result, runtime, store::HostLease};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub(crate) struct Resources {
    pub root: PathBuf,
    pub python: PathBuf,
    pub profile: PathBuf,
    pub marker: PathBuf,
    pub mode: &'static str,
    pub _host: HostLease,
    pub _browser: File,
}

pub(crate) fn read_login_token(reader: &mut BufReader<impl Read>) -> Result<String> {
    let mut token = Vec::new();
    for _ in 0..128 {
        let mut byte = [0u8; 1];
        reader
            .read_exact(&mut byte)
            .map_err(|_| "DEV_LOGIN_HELPER_OUTPUT_UNAVAILABLE")?;
        if byte[0] == b'\n' {
            if token.last() == Some(&b'\r') {
                token.pop();
            }
            return String::from_utf8(token).map_err(|_| "DEV_LOGIN_HELPER_OUTPUT_INVALID".into());
        }
        token.push(byte[0]);
    }
    Err("DEV_LOGIN_HELPER_OUTPUT_INVALID".into())
}

pub(crate) fn login_remaining(deadline: Instant, maximum: Duration) -> Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err("DEV_LOGIN_INTERACTION_TIMEOUT".into())
    } else {
        Ok(remaining.min(maximum))
    }
}

pub(crate) fn wait_login_enter(reader: impl Read + Send + 'static, wait: Duration) -> Result<()> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        // Never retain or export arbitrary terminal input. Three bytes are
        // sufficient to reject anything other than a single Enter.
        let mut line = String::new();
        let result = BufReader::new(reader.take(3))
            .read_line(&mut line)
            .map_err(|_| "DEV_LOGIN_TERMINAL_UNAVAILABLE".to_owned())
            .and_then(|_| {
                if matches!(line.as_str(), "\n" | "\r\n") {
                    Ok(())
                } else {
                    Err("DEV_LOGIN_ENTER_REQUIRED".into())
                }
            });
        let _ = tx.send(result);
    });
    rx.recv_timeout(wait)
        .map_err(|_| "DEV_LOGIN_INTERACTION_TIMEOUT".to_owned())?
}

pub(crate) fn cleanup_login_child(
    mut child: Child,
    job: &crate::process_job::Job,
    marker: &Path,
) -> Result<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut exit = loop {
        match child.try_wait() {
            Ok(Some(exit)) => break Some(exit),
            Ok(None) if std::time::Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(50));
            }
            _ => break None,
        }
    };
    if exit.is_none() {
        // The helper has not closed normally. Terminate only its retained Job.
        let _ = job.terminate();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while exit.is_none() && std::time::Instant::now() < deadline {
            exit = child.try_wait().ok().flatten();
            if exit.is_none() {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
    let exit = exit.ok_or("DEV_LOGIN_CLEANUP_UNVERIFIED")?;
    drop(child);
    if job.wait_empty(Duration::from_secs(5)).is_err() {
        job.terminate_and_wait_empty(Duration::from_secs(10))
            .map_err(|_| "DEV_LOGIN_CLEANUP_UNVERIFIED")?;
    }
    plain(marker, false).map_err(|_| "DEV_LOGIN_CLEANUP_UNVERIFIED")?;
    fs::remove_file(marker).map_err(|_| "DEV_LOGIN_CLEANUP_UNVERIFIED")?;
    Ok(exit)
}

pub(crate) fn run(
    prepared: Resources,
    helper_destination: &str,
    owner_record: Value,
) -> Result<Value> {
    if !std::io::stdin().is_terminal() {
        return Err("DEV_LOGIN_INTERACTIVE_TERMINAL_REQUIRED".into());
    }
    let python = runtime::browser_process_root(&prepared.python)?;
    let profile = runtime::browser_process_root(&prepared.profile)?;
    let marker = prepared.marker.clone();
    write_json_new(&marker, &owner_record)?;
    let mut command = Command::new(python);
    command
        .arg("-I")
        .arg("-c")
        .arg(include_str!("../../scripts/wake_development_login.py"))
        .arg(profile)
        .arg(helper_destination)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir(&prepared.root);
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            fs::remove_file(&marker).map_err(|_| "DEV_LOGIN_CLEANUP_UNVERIFIED")?;
            return Err("DEV_LOGIN_HELPER_START_FAILED".into());
        }
    };
    // The helper waits for START before importing SeleniumBase or launching a
    // browser, so assignment failure can only leave this exact idle process.
    let job = match crate::process_job::Job::assign(&child) {
        Ok(job) => job,
        Err(error) => {
            let _ = child.kill();
            let stopped = child.wait().is_ok();
            if !stopped {
                return Err("DEV_LOGIN_CLEANUP_UNVERIFIED".into());
            }
            fs::remove_file(&marker).map_err(|_| "DEV_LOGIN_CLEANUP_UNVERIFIED")?;
            return Err(error);
        }
    };
    // Bound the whole owned interaction, including browser opening, human
    // acknowledgement and normal close. Expiry still takes the same retained
    // Job cleanup path; it does not clear an earlier interrupted owner marker.
    let interaction_deadline = Instant::now() + Duration::from_secs(120);
    let interaction = (|| -> Result<()> {
        let output = child
            .stdout
            .take()
            .ok_or("DEV_LOGIN_HELPER_OUTPUT_UNAVAILABLE")?;
        let (tx, rx) = mpsc::sync_channel(2);
        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            for _ in 0..2 {
                if tx.send(read_login_token(&mut reader)).is_err() {
                    break;
                }
            }
        });
        let mut input = child
            .stdin
            .take()
            .ok_or("DEV_LOGIN_HELPER_INPUT_UNAVAILABLE")?;
        input
            .write_all(b"START\n")
            .and_then(|_| input.flush())
            .map_err(|_| "DEV_LOGIN_HELPER_INPUT_UNAVAILABLE")?;
        let opened = rx
            .recv_timeout(login_remaining(
                interaction_deadline,
                Duration::from_secs(120),
            )?)
            .map_err(|_| "DEV_LOGIN_BROWSER_OPEN_UNPROVEN")??;
        if opened != "LOGIN_BROWSER_OPEN" {
            return Err("DEV_LOGIN_BROWSER_OPEN_UNPROVEN".into());
        }
        println!(
            "LOGIN_BROWSER_OPEN — inspect/sign in in the visible browser, then press Enter here. This session has a 120-second interaction limit, followed by guarded cleanup."
        );
        std::io::stdout()
            .flush()
            .map_err(|_| "DEV_LOGIN_TERMINAL_UNAVAILABLE")?;
        wait_login_enter(
            std::io::stdin(),
            login_remaining(interaction_deadline, Duration::from_secs(120))?,
        )?;
        input
            .write_all(b"\n")
            .and_then(|_| input.flush())
            .map_err(|_| "DEV_LOGIN_HELPER_INPUT_UNAVAILABLE")?;
        let closed = rx
            .recv_timeout(login_remaining(
                interaction_deadline,
                Duration::from_secs(30),
            )?)
            .map_err(|_| "DEV_LOGIN_BROWSER_CLOSE_UNPROVEN")??;
        if closed != "LOGIN_BROWSER_CLOSED" {
            return Err("DEV_LOGIN_BROWSER_CLOSE_UNPROVEN".into());
        }
        Ok(())
    })();
    // Even a helper success is insufficient until all Chrome descendants in
    // this retained Job have exited. Any cleanup doubt keeps the sticky marker.
    let exit = cleanup_login_child(child, &job, &marker)?;
    interaction?;
    if !exit.success() {
        return Err("DEV_LOGIN_HELPER_FAILED".into());
    }
    Ok(json!({"mode":prepared.mode,
        "status":"LOGIN_WINDOW_CLOSED_UNVERIFIED","authenticationVerified":false}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::{fs::OpenOptionsExt, process::CommandExt};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        root: PathBuf,
        marker: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "catdesk-profile-login-owner-{}-{}-{}",
                std::process::id(),
                crate::store::now(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("logs")).unwrap();
            let marker = root.join("logs/profile-login-active.json");
            write_json_new(&marker, &json!({"fixture":true})).unwrap();
            Self { root, marker }
        }
        fn child(&self) -> Child {
            Command::new(r"C:\Windows\System32\cmd.exe")
                .args(["/d", "/q", "/c", "set /p CATDESK_LOGIN_FIXTURE="])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000)
                .spawn()
                .unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            if self.marker.exists() {
                let _ = fs::remove_file(&self.marker);
            }
            let _ = fs::remove_dir(self.root.join("logs"));
            if let Err(error) = fs::remove_dir(&self.root) {
                eprintln!("login fixture retained: {error}");
            }
        }
    }
    #[test]
    fn actual_owned_child_cleanup_proves_empty_job_before_marker_removal() {
        let f = Fixture::new();
        let mut child = f.child();
        let job = crate::process_job::Job::assign(&child).unwrap();
        drop(child.stdin.take());
        let _exit = cleanup_login_child(child, &job, &f.marker).unwrap();
        assert_eq!(job.active_processes().unwrap(), 0);
        assert!(!f.marker.exists());
    }
    #[test]
    fn actual_cleanup_refusal_retains_the_original_marker() {
        let f = Fixture::new();
        let before = fs::read(&f.marker).unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&f.marker)
            .unwrap();
        let mut child = f.child();
        let job = crate::process_job::Job::assign(&child).unwrap();
        drop(child.stdin.take());
        assert_eq!(
            cleanup_login_child(child, &job, &f.marker).unwrap_err(),
            "DEV_LOGIN_CLEANUP_UNVERIFIED"
        );
        assert_eq!(job.active_processes().unwrap(), 0);
        assert!(f.marker.exists());
        drop(held);
        assert_eq!(fs::read(&f.marker).unwrap(), before);
        assert_eq!(
            crate::runtime::browser_session_lock(&f.root, Duration::ZERO).unwrap_err(),
            "BROWSER_PROFILE_LOGIN_OWNER_RECONCILIATION_REQUIRED"
        );
        assert!(!f.root.join("browser-session.lock").exists());
        assert_eq!(fs::read(&f.marker).unwrap(), before);
    }
}
