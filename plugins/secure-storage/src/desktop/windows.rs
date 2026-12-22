//! Values encrypted with DPAPI (`CryptProtectData`) for the signed-in
//! user, one file each under istmo's local data directory.
#![allow(unsafe_code, reason = "DPAPI calls and freeing their output")]
#![allow(
    clippy::unused_async,
    reason = "the store's methods are async on every platform; the Linux one awaits D-Bus"
)]

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

use crate::{Namespace, SecretKey, SecureStorageError, StorageAvailability};

/// Directory under `data_local_dir` holding every namespace.
const ROOT: &str = "istmo-secure-storage";
/// First byte of every file: the layout version.
const FORMAT_V1: u8 = 1;

/// Stateless: files live under istmo's `data_local_dir`.
#[derive(Debug, Clone, Default)]
pub(super) struct Store;

impl Store {
    fn root() -> PathBuf {
        istmo_core::path::data_local_dir().join(ROOT)
    }

    pub(super) async fn availability(&self) -> StorageAvailability {
        match protect(b"", b"dev.istmo.secure_storage probe") {
            Ok(_) => StorageAvailability::Available,
            Err(err) => StorageAvailability::Unavailable(err.to_string()),
        }
    }

    pub(super) async fn get(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
    ) -> Result<Option<Vec<u8>>, SecureStorageError> {
        let path = file_path(&Self::root(), namespace, key);
        let stored = match fs::read(&path) {
            Ok(stored) => stored,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(io_error("read", &err)),
        };
        let Some((&FORMAT_V1, blob)) = stored.split_first() else {
            return Err(SecureStorageError::Corrupted);
        };
        unprotect(blob, &entropy(namespace, key)).map(Some)
    }

    pub(super) async fn set(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
        value: &[u8],
    ) -> Result<(), SecureStorageError> {
        let blob = protect(value, &entropy(namespace, key))?;
        let path = file_path(&Self::root(), namespace, key);
        write_atomically(&path, &blob).map_err(|err| io_error("write", &err))
    }

    pub(super) async fn delete(
        &self,
        namespace: &Namespace,
        key: &SecretKey,
    ) -> Result<(), SecureStorageError> {
        match fs::remove_file(file_path(&Self::root(), namespace, key)) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(io_error("delete", &err)),
            _ => Ok(()),
        }
    }

    pub(super) async fn clear(&self, namespace: &Namespace) -> Result<(), SecureStorageError> {
        match fs::remove_dir_all(namespace_dir(&Self::root(), namespace)) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(io_error("clear", &err)),
            _ => Ok(()),
        }
    }
}

/// `n-<hex>`: names are case-sensitive, NTFS is not, and a trailing `.`
/// or a reserved device name (`con`, `nul`) would be mangled.
fn namespace_dir(root: &Path, namespace: &Namespace) -> PathBuf {
    root.join(hex_name("n-", namespace.as_str()))
}

fn file_path(root: &Path, namespace: &Namespace, key: &SecretKey) -> PathBuf {
    namespace_dir(root, namespace).join(hex_name("k-", key.as_str()))
}

fn hex_name(prefix: &str, name: &str) -> String {
    let mut out = String::with_capacity(prefix.len() + 2 * name.len());
    out.push_str(prefix);
    for byte in name.bytes() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Binds a file to its namespace and key: renamed to another key, it no
/// longer decrypts.
fn entropy(namespace: &Namespace, key: &SecretKey) -> Vec<u8> {
    format!("dev.istmo.secure_storage\0{namespace}\0{key}").into_bytes()
}

/// Write `blob` to a sibling temporary file, then rename it over `path`.
fn write_atomically(path: &Path, blob: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("secret path has no parent"))?;
    fs::create_dir_all(dir)?;
    let temp = dir.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(&[FORMAT_V1])?;
        file.write_all(blob)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

fn io_error(action: &str, err: &io::Error) -> SecureStorageError {
    SecureStorageError::Backend(format!("{action} secret file: {err}"))
}

fn blob(bytes: &[u8]) -> Result<CRYPT_INTEGER_BLOB, SecureStorageError> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len()).map_err(|_| SecureStorageError::ValueTooLarge)?,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// Take the output of `CryptProtectData` / `CryptUnprotectData`.
fn take_output(out: &CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let bytes = if out.pbData.is_null() {
        Vec::new()
    } else {
        // SAFETY: on success DPAPI hands over `cbData` initialised bytes at
        // `pbData`, valid until `LocalFree` below.
        unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec()
    };
    if !out.pbData.is_null() {
        // SAFETY: `pbData` was allocated by DPAPI with `LocalAlloc`, which
        // its documentation says to free with `LocalFree`, once.
        unsafe { LocalFree(out.pbData.cast()) };
    }
    bytes
}

fn protect(value: &[u8], entropy: &[u8]) -> Result<Vec<u8>, SecureStorageError> {
    let input = blob(value)?;
    let entropy = blob(entropy)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: `input` and `entropy` borrow live slices DPAPI only reads;
    // the description, reserved and prompt pointers may be null; `out`
    // receives a `LocalAlloc` buffer taken over by `take_output`.
    let ok = unsafe {
        CryptProtectData(
            &raw const input,
            ptr::null(),
            &raw const entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut out,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        return Err(SecureStorageError::Backend(format!(
            "CryptProtectData: {err}"
        )));
    }
    Ok(take_output(&out))
}

fn unprotect(stored: &[u8], entropy: &[u8]) -> Result<Vec<u8>, SecureStorageError> {
    let input = blob(stored)?;
    let entropy = blob(entropy)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    // SAFETY: as in `protect`; the description out-pointer may be null.
    let ok = unsafe {
        CryptUnprotectData(
            &raw const input,
            ptr::null_mut(),
            &raw const entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut out,
        )
    };
    if ok == 0 {
        // Wrong entropy, another user's or another machine's blob, a
        // damaged file: none of them decrypts again.
        return Err(SecureStorageError::Corrupted);
    }
    Ok(take_output(&out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_survive_ntfs() {
        let ns = Namespace::new("Acct.").unwrap();
        let key = SecretKey::new("con").unwrap();
        let path = file_path(Path::new("root"), &ns, &key);
        assert_eq!(
            path,
            Path::new("root").join("n-416363742e").join("k-636f6e")
        );
    }

    #[test]
    fn values_round_trip_and_are_bound_to_their_key() {
        let sealed = protect(b"secret", b"a").unwrap();
        assert_eq!(unprotect(&sealed, b"a").unwrap(), b"secret");
        assert_eq!(unprotect(&sealed, b"b"), Err(SecureStorageError::Corrupted));
    }
}
