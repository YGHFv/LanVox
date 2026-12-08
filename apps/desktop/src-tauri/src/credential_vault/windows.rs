//! Generic credentials are protected for the current Windows user. This is
//! storage at rest, not an authorization boundary against code in that user.
use super::{StoredDockerCredential, CORRUPT, INVALID, IO, MAX_RECORD_BYTES};
use ::windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
            CRED_TYPE_GENERIC,
        },
    },
};

pub(super) const TARGET: &str = "LanVox/com.ygvlive.lanvox/docker-session/v1";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

struct CredentialAllocation(*mut CREDENTIALW);
impl Drop for CredentialAllocation {
    fn drop(&mut self) {
        // SAFETY: only a successful CredReadW pointer enters this owner.
        unsafe { CredFree(self.0.cast()) };
    }
}

pub(super) fn read(target: &str) -> Result<Option<StoredDockerCredential>, String> {
    let target = wide(target);
    let mut pointer = std::ptr::null_mut();
    // SAFETY: target is terminated UTF-16 and pointer is a valid output slot.
    if let Err(error) =
        unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0, &mut pointer) }
    {
        return if error.code() == ERROR_NOT_FOUND.to_hresult() {
            Ok(None)
        } else {
            Err(IO.into())
        };
    }
    if pointer.is_null() {
        return Err(CORRUPT.into());
    }
    let allocation = CredentialAllocation(pointer);
    // SAFETY: CredReadW owns a valid CREDENTIALW and its buffers until CredFree.
    let credential = unsafe { &*allocation.0 };
    if credential.Type != CRED_TYPE_GENERIC
        || credential.CredentialBlobSize == 0
        || credential.CredentialBlobSize as usize > MAX_RECORD_BYTES
        || credential.CredentialBlob.is_null()
    {
        return Err(CORRUPT.into());
    }
    // SAFETY: size and blob come from the same Windows-owned allocation.
    let blob = unsafe {
        std::slice::from_raw_parts(
            credential.CredentialBlob,
            credential.CredentialBlobSize as usize,
        )
    };
    let record: StoredDockerCredential = serde_json::from_slice(blob).map_err(|_| CORRUPT)?;
    record.validate().map_err(|_| CORRUPT)?;
    Ok(Some(record))
}

pub(super) fn write(target: &str, record: &StoredDockerCredential) -> Result<(), String> {
    record.validate_for_write()?;
    let mut target = wide(target);
    let mut user = wide("LanVox Docker session");
    let mut blob = serde_json::to_vec(record).map_err(|_| INVALID)?;
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        UserName: PWSTR(user.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // SAFETY: every pointer in credential is live for this synchronous call;
    // Windows copies the blob. Local-machine persistence is scoped to this user.
    unsafe { CredWriteW(&credential, 0) }.map_err(|_| IO.into())
}

pub(super) fn delete(target: &str) -> Result<(), String> {
    let target = wide(target);
    // SAFETY: fixed or isolated-test target is valid terminated UTF-16.
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0) } {
        Ok(()) => Ok(()),
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
        Err(_) => Err(IO.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TemporarySlot(String);
    impl Drop for TemporarySlot {
        fn drop(&mut self) {
            let _ = delete(&self.0);
        }
    }

    #[test]
    fn native_generic_credentials_roundtrip_replace_and_delete_in_an_isolated_slot() {
        // Never read or overwrite the actual application slot, including on
        // failure. No real account credentials are used by this verification.
        let slot = TemporarySlot(format!(
            "LanVoxVerification/{}/{}/docker-session",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        assert!(read(&slot.0).unwrap().is_none());
        let mut record = StoredDockerCredential {
            schema: 2,
            server_url: "https://[2001:db8::1]:8443/api".into(),
            token: "synthetic-verification-bearer".into(),
            expires_at: 4_102_444_800_000,
            username: Some("verification-user".into()),
            password: Some("verification-password".into()),
        };
        write(&slot.0, &record).unwrap();
        let restored = read(&slot.0).unwrap().unwrap();
        assert!(restored.token == record.token && restored.server_url == record.server_url);
        assert!(restored.schema == 2);
        assert!(restored.username == record.username && restored.password == record.password);
        record.token = "synthetic-replacement".into();
        write(&slot.0, &record).unwrap();
        assert!(read(&slot.0).unwrap().unwrap().token == record.token);
        delete(&slot.0).unwrap();
        delete(&slot.0).unwrap();
        assert!(read(&slot.0).unwrap().is_none());
    }
}
