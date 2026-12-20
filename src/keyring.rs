// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Secrets (provider API keys) in GNOME Keyring via `secret-tool`.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

fn attrs(id: &str) -> [&str; 4] {
    ["service", "espial", "account", id]
}

/// Ask on the terminal (hidden input) and save what the user types.
pub fn store_prompt(id: &str, label: &str) -> Result<(), String> {
    let st = Command::new("secret-tool")
        .args(["store", "--label", label])
        .args(attrs(id))
        .status()
        .map_err(|e| format!("can't run secret-tool: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err("secret-tool didn't save it".into())
    }
}

/// `Ok(None)` when nothing is saved, or `Err` if `secret-tool` is unavailable/locked/timed out.
pub fn lookup(id: &str) -> Result<Option<String>, String> {
    let mut child = Command::new("secret-tool")
        .arg("lookup")
        .args(attrs(id))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't run secret-tool: {e}"))?;

    let deadline = Instant::now() + LOOKUP_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("secret-tool timed out (keyring may be locked)".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("waiting for secret-tool: {e}")),
        }
    };

    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }

    if status.success() {
        let s = stdout.trim().to_string();
        return Ok((!s.is_empty()).then_some(s));
    }
    let err_trimmed = stderr.trim();
    if err_trimmed.is_empty() && status.code() == Some(1) {
        return Ok(None);
    }
    Err(if err_trimmed.is_empty() {
        format!("secret-tool exited with {status}")
    } else {
        format!("secret-tool: {err_trimmed}")
    })
}

pub fn clear(id: &str) {
    let _ = Command::new("secret-tool")
        .arg("clear")
        .args(attrs(id))
        .status();
}
