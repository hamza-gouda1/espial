//! Secrets (Z.ai API keys) in GNOME Keyring via `secret-tool`.

use std::process::Command;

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

/// `Ok(None)` when nothing is saved (or the keyring is locked).
pub fn lookup(id: &str) -> Result<Option<String>, String> {
    let out = Command::new("secret-tool")
        .arg("lookup")
        .args(attrs(id))
        .output()
        .map_err(|e| format!("can't run secret-tool: {e}"))?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok((!s.is_empty()).then_some(s))
}

pub fn clear(id: &str) {
    let _ = Command::new("secret-tool")
        .arg("clear")
        .args(attrs(id))
        .status();
}
