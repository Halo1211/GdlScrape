//! OS-protected reusable secrets, compatible with Python's legacy vault.
#[cfg(windows)]
use base64::Engine;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const SERVICE_NAME: &str = "Gallery-DL-GUI";
pub const VAULT_FILE: &str = "secure_secrets.json";

pub trait KeyringBackend: Send + Sync {
    fn get(&self, reference: &str) -> Result<Option<String>, String>;
    fn set(&self, reference: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, reference: &str) -> Result<(), String>;
}

#[cfg(not(windows))]
struct NativeKeyring;
#[cfg(not(windows))]
impl KeyringBackend for NativeKeyring {
    fn get(&self, r: &str) -> Result<Option<String>, String> {
        keyring::Entry::new(SERVICE_NAME, r)
            .map_err(|e| e.to_string())?
            .get_password()
            .map(Some)
            .or_else(|e| match e {
                keyring::Error::NoEntry => Ok(None),
                other => Err(other.to_string()),
            })
    }
    fn set(&self, r: &str, s: &str) -> Result<(), String> {
        keyring::Entry::new(SERVICE_NAME, r)
            .map_err(|e| e.to_string())?
            .set_password(s)
            .map_err(|e| e.to_string())
    }
    fn delete(&self, r: &str) -> Result<(), String> {
        match keyring::Entry::new(SERVICE_NAME, r)
            .map_err(|e| e.to_string())?
            .delete_credential()
        {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

pub struct SecretVault {
    path: PathBuf,
    keyring: Option<Box<dyn KeyringBackend>>,
}

impl SecretVault {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            keyring: native_backend(),
        }
    }
    pub fn with_backend(
        path: impl Into<PathBuf>,
        backend: Option<Box<dyn KeyringBackend>>,
    ) -> Self {
        Self {
            path: path.into(),
            keyring: backend,
        }
    }
    pub fn backend_name(&self) -> &'static str {
        if self.keyring.is_some() {
            "System keyring"
        } else if cfg!(windows) {
            "Windows DPAPI"
        } else {
            "Unavailable"
        }
    }
    pub fn available(&self) -> bool {
        self.keyring.is_some() || cfg!(windows)
    }
    pub fn new_reference() -> String {
        format!("account:{}", uuid_hex())
    }
    pub fn set(&self, reference: &str, secret: &str) -> Result<(), String> {
        if reference.is_empty() {
            return Err("Secret reference is required".into());
        }
        if let Some(kr) = &self.keyring {
            let mut values = if self.path.exists() {
                self.read_values(true)?
            } else {
                Map::new()
            };
            let previous = if values.contains_key(reference) {
                kr.get(reference)?
            } else {
                None
            };
            kr.set(reference, secret)?;
            if values.remove(reference).is_some()
                && let Err(cleanup) = write_values(&self.path, &values)
            {
                let rollback = match previous {
                    Some(old) => kr.set(reference, &old),
                    None => kr.delete(reference),
                };
                if rollback.is_err() {
                    return Err(format!(
                        "Secret update cleanup failed and keyring rollback failed: {cleanup}"
                    ));
                }
                return Err(cleanup);
            }
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            return Err("Install the optional 'keyring' package to store secrets securely".into());
        }
        #[cfg(windows)]
        {
            let mut values = self.read_values(true)?;
            values.insert(
                reference.to_owned(),
                Value::String(
                    base64::engine::general_purpose::STANDARD
                        .encode(dpapi(secret.as_bytes(), false)?),
                ),
            );
            write_values(&self.path, &values)
        }
    }
    pub fn get(&self, reference: &str) -> Result<Option<String>, String> {
        if reference.is_empty() {
            return Ok(None);
        }
        if let Some(kr) = &self.keyring
            && let Some(s) = kr.get(reference)?
        {
            return Ok(Some(s));
        }
        #[cfg(not(windows))]
        {
            Ok(None)
        }
        #[cfg(windows)]
        {
            let values = self.read_values(true)?;
            match values.get(reference).and_then(Value::as_str) {
                Some(encoded) if !encoded.is_empty() => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|e| e.to_string())?;
                    String::from_utf8(dpapi(&bytes, true)?)
                        .map(Some)
                        .map_err(|e| e.to_string())
                }
                _ => Ok(None),
            }
        }
    }
    pub fn delete(&self, reference: &str) -> Result<(), String> {
        if reference.is_empty() {
            return Ok(());
        }
        let mut values = if self.path.exists() {
            self.read_values(true)?
        } else {
            Map::new()
        };
        if let Some(kr) = &self.keyring
            && kr.get(reference)?.is_some()
        {
            kr.delete(reference)?;
        }
        if values.remove(reference).is_some() {
            write_values(&self.path, &values)?;
        }
        Ok(())
    }
    fn read_values(&self, strict: bool) -> Result<Map<String, Value>, String> {
        if !self.path.exists() {
            return Ok(Map::new());
        }
        let raw = gdl_core::read_text_safely(&self.path).map_err(|e| {
            if strict {
                format!("Secure secret vault is unreadable; the existing file was preserved: {e}")
            } else {
                e
            }
        })?;
        let value: Value = serde_json::from_str(&raw).map_err(|e| {
            format!("Secure secret vault is unreadable; the existing file was preserved: {e}")
        })?;
        value.as_object().cloned().ok_or_else(|| {
            "Secure secret vault must contain a JSON object; the existing file was preserved".into()
        })
    }
}

fn write_values(path: &Path, values: &Map<String, Value>) -> Result<(), String> {
    let text = serde_json::to_string_pretty(values).map_err(|e| e.to_string())?;
    gdl_core::atomic_write_text(path, &text).map_err(|e| e.to_string())
}
fn native_backend() -> Option<Box<dyn KeyringBackend>> {
    #[cfg(not(windows))]
    {
        Some(Box::new(NativeKeyring))
    }
    #[cfg(windows)]
    {
        Some(Box::new(WindowsCredentials))
    }
}
fn uuid_hex() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{:032x}",
        (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()))
            ^ NEXT.fetch_add(1, Ordering::Relaxed) as u128
    )
}

#[cfg(windows)]
struct WindowsCredentials;
#[cfg(windows)]
impl KeyringBackend for WindowsCredentials {
    fn get(&self, reference: &str) -> Result<Option<String>, String> {
        win_get(reference)
    }
    fn set(&self, reference: &str, secret: &str) -> Result<(), String> {
        win_set(reference, secret)
    }
    fn delete(&self, reference: &str) -> Result<(), String> {
        win_delete(reference)
    }
}

#[cfg(windows)]
struct WindowsVaultLock(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl WindowsVaultLock {
    fn acquire() -> Result<Self, String> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::Threading::{CreateMutexW, INFINITE, WaitForSingleObject};
        let name: Vec<u16> = std::ffi::OsStr::new("Local\\Gallery-DL-GUI-Credential-Migration")
            .encode_wide()
            .chain(Some(0))
            .collect();
        // SAFETY: name is NUL terminated and CreateMutexW copies it synchronously.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // SAFETY: handle is a valid mutex returned by CreateMutexW.
        let wait = unsafe { WaitForSingleObject(handle, INFINITE) };
        if wait != 0 && wait != 0x80 {
            // Capture the wait error before CloseHandle can overwrite the
            // thread's last-error value.
            let error = std::io::Error::last_os_error();
            // SAFETY: handle was returned by CreateMutexW and has not been closed.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
            return Err(error.to_string());
        }
        Ok(Self(handle))
    }
}

#[cfg(windows)]
impl Drop for WindowsVaultLock {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Threading::ReleaseMutex;
        // SAFETY: this thread acquired the mutex and owns its valid handle.
        unsafe {
            ReleaseMutex(self.0);
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn win_get(reference: &str) -> Result<Option<String>, String> {
    let _lock = WindowsVaultLock::acquire()?;
    unsafe {
        let primary = read_credential(SERVICE_NAME);
        match primary? {
            Some(c) if c.1 == reference => Ok(Some(c.0)),
            _ => read_credential(&format!("{reference}@{SERVICE_NAME}")).map(|v| v.map(|x| x.0)),
        }
    }
}
#[cfg(windows)]
unsafe fn read_credential(target: &str) -> Result<Option<(String, String)>, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::Credentials::{
        CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
    };
    let name: Vec<u16> = std::ffi::OsStr::new(target)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: target is NUL terminated; output is initialized by CredReadW and freed by CredFree.
    if unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) } == 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(1168) {
            return Ok(None);
        }
        return Err(error.to_string());
    }
    // SAFETY: successful CredReadW returns a valid credential allocation.
    let result = unsafe {
        let c = &*ptr;
        let user = wide(c.UserName);
        let bytes = if c.CredentialBlobSize == 0 || c.CredentialBlob.is_null() {
            &[][..]
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
        };
        let decoded = if bytes.len() % 2 == 0 {
            let words: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes(*b))
                .collect();
            String::from_utf16(&words)
                .unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned())
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        };
        (decoded, user)
    };
    // SAFETY: ptr was allocated by CredReadW.
    unsafe {
        CredFree(ptr.cast());
    }
    Ok(Some(result))
}
#[cfg(windows)]
unsafe fn wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
}
#[cfg(windows)]
fn win_set(reference: &str, secret: &str) -> Result<(), String> {
    let _lock = WindowsVaultLock::acquire()?;
    if let Some((old_secret, old_user)) = unsafe { read_credential(SERVICE_NAME)? }
        && old_user != reference
    {
        unsafe {
            write_credential(
                &format!("{old_user}@{SERVICE_NAME}"),
                &old_user,
                &old_secret,
            )?;
        }
    }
    unsafe { write_credential(SERVICE_NAME, reference, secret) }
}
#[cfg(windows)]
unsafe fn write_credential(target: &str, user: &str, secret: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_ENTERPRISE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
    };
    let mut t: Vec<u16> = std::ffi::OsStr::new(target)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut u: Vec<u16> = std::ffi::OsStr::new(user)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut blob: Vec<u8> = secret.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let comment: Vec<u16> = "Stored using python-keyring\0".encode_utf16().collect();
    let c = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: t.as_mut_ptr(),
        Comment: comment.as_ptr() as *mut u16,
        LastWritten: windows_sys::Win32::Foundation::FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        },
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_ENTERPRISE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: u.as_mut_ptr(),
    };
    // SAFETY: all pointers remain valid through the synchronous CredWriteW call.
    if unsafe { CredWriteW(&c, 0) } == 0 {
        Err(std::io::Error::last_os_error().to_string())
    } else {
        Ok(())
    }
}
#[cfg(windows)]
fn win_delete(reference: &str) -> Result<(), String> {
    let _lock = WindowsVaultLock::acquire()?;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
    for target in [
        SERVICE_NAME.to_owned(),
        format!("{reference}@{SERVICE_NAME}"),
    ] {
        if let Some((_, user)) = unsafe { read_credential(&target)? } {
            if user != reference {
                continue;
            }
            let wide: Vec<u16> = std::ffi::OsStr::new(&target)
                .encode_wide()
                .chain(Some(0))
                .collect();
            // ERROR_NOT_FOUND means that credential was already absent.
            let deleted = unsafe { CredDeleteW(wide.as_ptr(), CRED_TYPE_GENERIC, 0) };
            if deleted == 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(1168) {
                    return Err(error.to_string());
                }
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn dpapi(data: &[u8], decrypt: bool) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: input references data for the call; output is allocated by DPAPI and released with LocalFree.
    let ok = unsafe {
        if decrypt {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let result =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData.cast());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeKeyring(Mutex<HashMap<String, String>>);

    impl KeyringBackend for FakeKeyring {
        fn get(&self, reference: &str) -> Result<Option<String>, String> {
            Ok(self
                .0
                .lock()
                .map_err(|e| e.to_string())?
                .get(reference)
                .cloned())
        }
        fn set(&self, reference: &str, secret: &str) -> Result<(), String> {
            self.0
                .lock()
                .map_err(|e| e.to_string())?
                .insert(reference.into(), secret.into());
            Ok(())
        }
        fn delete(&self, reference: &str) -> Result<(), String> {
            self.0.lock().map_err(|e| e.to_string())?.remove(reference);
            Ok(())
        }
    }

    #[test]
    fn backend_name_and_availability_follow_backend() {
        let vault = SecretVault::with_backend("unused", Some(Box::new(FakeKeyring::default())));
        assert_eq!(vault.backend_name(), "System keyring");
        assert!(vault.available());
    }

    #[test]
    fn references_are_unique_and_prefixed() {
        let first = SecretVault::new_reference();
        let second = SecretVault::new_reference();
        assert!(first.starts_with("account:"));
        assert_ne!(first, second);
    }

    #[test]
    fn keyring_round_trip_and_delete() {
        let backend = Box::<FakeKeyring>::default();
        let vault = SecretVault::with_backend("unused", Some(backend));
        vault.set("ref", "sëcret").expect("set succeeds");
        assert_eq!(
            vault.get("ref").expect("get succeeds").as_deref(),
            Some("sëcret")
        );
        vault.delete("ref").expect("delete succeeds");
        assert_eq!(vault.get("ref").expect("get succeeds"), None);
    }

    #[test]
    fn empty_references_are_noops_or_rejected() {
        let vault = SecretVault::with_backend("unused", Some(Box::new(FakeKeyring::default())));
        assert!(vault.set("", "value").is_err());
        assert_eq!(vault.get("").expect("empty lookup"), None);
        vault.delete("").expect("empty delete");
    }

    #[test]
    fn vault_file_round_trip_preserves_other_values() {
        let path = std::env::temp_dir().join(format!("gdl-store-vault-{}.json", uuid_hex()));
        let vault = SecretVault::with_backend(&path, Some(Box::new(FakeKeyring::default())));
        let mut values = Map::new();
        values.insert("legacy".into(), Value::String("ciphertext".into()));
        write_values(&path, &values).expect("write values");
        vault.set("new", "secret").expect("keyring set");
        assert_eq!(
            vault.read_values(true).expect("read values").get("legacy"),
            values.get("legacy")
        );
        fs::remove_file(path).expect("cleanup");
    }

    #[cfg(windows)]
    #[test]
    fn windows_credential_round_trip_and_cleanup() {
        let reference = format!("gdl-test-{}", uuid_hex());
        if let Err(error) = win_set(&reference, "test secret") {
            if error.contains("1312") || error.contains("logon session does not exist") {
                return;
            }
            panic!("credential write: {error}");
        }
        assert_eq!(
            win_get(&reference).expect("credential read").as_deref(),
            Some("test secret")
        );
        win_delete(&reference).expect("credential delete");
        assert_eq!(win_get(&reference).expect("credential missing"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_compound_credentials_preserve_accounts() {
        let a = format!("gdl-test-a-{}", uuid_hex());
        let b = format!("gdl-test-b-{}", uuid_hex());
        if let Err(error) = win_set(&a, "secret A") {
            if error.contains("1312") || error.contains("logon session does not exist") {
                return;
            }
            panic!("set A: {error}");
        }
        if let Err(error) = win_set(&b, "secret B") {
            if error.contains("1312") || error.contains("logon session does not exist") {
                let _ = win_delete(&a);
                return;
            }
            panic!("set B: {error}");
        }
        assert_eq!(win_get(&a).expect("get A").as_deref(), Some("secret A"));
        assert_eq!(win_get(&b).expect("get B").as_deref(), Some("secret B"));
        win_delete(&a).expect("delete A");
        assert_eq!(
            win_get(&b).expect("get B after delete A").as_deref(),
            Some("secret B")
        );
        win_delete(&b).expect("cleanup B");
        win_delete(&a).expect("cleanup A");
    }

    #[cfg(windows)]
    #[test]
    fn concurrent_windows_credential_updates_preserve_every_secret() {
        let references: Vec<String> = (0..12)
            .map(|index| format!("{}-{index}", SecretVault::new_reference()))
            .collect();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(references.len()));
        let threads: Vec<_> = references
            .iter()
            .map(|reference| {
                let reference = reference.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    win_set(&reference, &format!("secret-{reference}"))
                })
            })
            .collect();
        for thread in threads {
            let result = thread.join().expect("credential writer thread");
            if let Err(error) = result {
                if error.contains("1312") || error.contains("logon session does not exist") {
                    for reference in &references {
                        let _ = win_delete(reference);
                    }
                    return;
                }
                panic!("credential write failed: {error}");
            }
        }
        for reference in &references {
            assert_eq!(
                win_get(reference).expect("credential read").as_deref(),
                Some(format!("secret-{reference}").as_str())
            );
        }
        for reference in &references {
            win_delete(reference).expect("credential cleanup");
        }
    }
}
