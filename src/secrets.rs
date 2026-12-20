//! Password storage.
//!
//! On macOS passwords live in the login Keychain (service "Tabgate", account = connection id), so you can
//! see or delete them in the Keychain Access app.
//! On other systems (only used for development) they go to a file readable only by you.

const SERVICE: &str = "Tabgate";
/// Passwords saved before the rename are under the old name; they're moved over the first time they're used.
#[cfg(target_os = "macos")]
const LEGACY_SERVICE: &str = "TabRDP";

#[cfg(target_os = "macos")]
pub fn set(id: &str, password: &str) -> Result<(), String> {
    keyring::Entry::new(SERVICE, id)
        .and_then(|e| e.set_password(password))
        .map_err(|e| format!("Keychain error: {e}"))
}

#[cfg(target_os = "macos")]
pub fn get(id: &str) -> Option<String> {
    if let Some(p) = keyring::Entry::new(SERVICE, id).ok().and_then(|e| e.get_password().ok()) {
        return Some(p);
    }
    let legacy = keyring::Entry::new(LEGACY_SERVICE, id).ok()?;
    let p = legacy.get_password().ok()?;
    if set(id, &p).is_ok() {
        let _ = legacy.delete_credential();
    }
    Some(p)
}

#[cfg(target_os = "macos")]
pub fn delete(id: &str) {
    for service in [SERVICE, LEGACY_SERVICE] {
        if let Ok(e) = keyring::Entry::new(service, id) {
            let _ = e.delete_credential();
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod file {
    use std::collections::HashMap;
    use std::path::PathBuf;

    pub fn path() -> PathBuf {
        crate::store::data_dir().join("secrets-dev-only.json")
    }

    pub fn load() -> HashMap<String, String> {
        std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(map: &HashMap<String, String>) -> Result<(), String> {
        let p = path();
        std::fs::write(&p, serde_json::to_vec(map).unwrap()).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set(id: &str, password: &str) -> Result<(), String> {
    let _ = SERVICE;
    let mut m = file::load();
    m.insert(id.to_string(), password.to_string());
    file::save(&m)
}

#[cfg(not(target_os = "macos"))]
pub fn get(id: &str) -> Option<String> {
    file::load().get(id).cloned()
}

#[cfg(not(target_os = "macos"))]
pub fn delete(id: &str) {
    let mut m = file::load();
    if m.remove(id).is_some() {
        let _ = file::save(&m);
    }
}
