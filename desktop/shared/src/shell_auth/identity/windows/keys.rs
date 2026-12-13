use std::mem::size_of;
use std::sync::Mutex;

use windows::{
    core::{w, PCWSTR},
    Win32::Security::{Cryptography::*, OBJECT_SECURITY_INFORMATION},
};

use crate::shell_auth::identity::{format_label, release, IdentityError};

const INVALID: IdentityError = IdentityError::KeyUnavailable;
const MISSING_KEY: u32 = 0x8009_0016; // NTE_BAD_KEYSET
const CONSENT: u32 = NCRYPT_UI_PROTECT_KEY_FLAG | NCRYPT_UI_FORCE_HIGH_PROTECTION_FLAG;
static KEYSTORE: Mutex<()> = Mutex::new(());

pub(in crate::shell_auth::identity) struct Key {
    name: Vec<u16>,
    public: [u8; 65],
}

impl Key {
    pub(in crate::shell_auth::identity) fn open_for_account(
        account: [u8; 32],
        allow_creation: bool,
    ) -> Result<Self, IdentityError> {
        let _guard = KEYSTORE.lock().map_err(|_| INVALID)?;
        let name: Vec<_> = format_label("Aleph.Shell.Enrollment.v1", account)
            .encode_utf16()
            .chain([0])
            .collect();
        let provider = Provider::open()?;
        let private = match provider.lookup(&name)? {
            Some(private) => private,
            None if !allow_creation => return Err(INVALID),
            None => provider
                .create(&name)
                .or_else(|_| provider.lookup(&name)?.ok_or(INVALID))?,
        };
        let public = private.public_key()?;
        Ok(Self { name, public })
    }

    pub(in crate::shell_auth::identity) fn public_key(&self) -> Result<[u8; 65], IdentityError> {
        self.current()?;
        Ok(self.public)
    }

    pub(in crate::shell_auth::identity) fn sign(
        &self,
        message: &[u8],
    ) -> Result<Vec<u8>, IdentityError> {
        let (_provider, key) = self.current()?;
        let mut signature = [0u8; 64];
        let mut length = 0;
        unsafe {
            NCryptSignHash(
                key.0,
                None,
                &release::sha256(message),
                Some(&mut signature),
                &mut length,
                NCRYPT_FLAGS(0),
            )
        }
        .map_err(|_| INVALID)?;
        if length != signature.len() as u32 {
            return Err(INVALID);
        }
        self.current()?;
        let mut der = vec![0x30, 0];
        append_der_integer(&mut der, &signature[..32])?;
        append_der_integer(&mut der, &signature[32..])?;
        der[1] = (der.len() - 2) as u8;
        Ok(der)
    }

    pub(in crate::shell_auth::identity) fn invalidate(self) -> Result<(), IdentityError> {
        let _guard = KEYSTORE.lock().map_err(|_| INVALID)?;
        let (provider, key) = self.current()?;
        unsafe { NCryptDeleteKey(key.0, NCRYPT_SILENT_FLAG.0) }.map_err(|_| INVALID)?;
        std::mem::forget(key); // NCryptDeleteKey consumes the handle on success.
        if provider.lookup(&self.name)?.is_some() {
            return Err(INVALID);
        }
        Ok(())
    }

    fn current(&self) -> Result<(Provider, PrivateKey), IdentityError> {
        let provider = Provider::open()?;
        let key = provider.lookup(&self.name)?.ok_or(INVALID)?;
        if key.public_key()? != self.public {
            return Err(INVALID);
        }
        Ok((provider, key))
    }
}

struct Provider(NCRYPT_PROV_HANDLE);

impl Drop for Provider {
    fn drop(&mut self) {
        let _ = unsafe { NCryptFreeObject(NCRYPT_HANDLE(self.0 .0)) };
    }
}

impl Provider {
    fn open() -> Result<Self, IdentityError> {
        let mut provider = NCRYPT_PROV_HANDLE::default();
        unsafe { NCryptOpenStorageProvider(&mut provider, MS_PLATFORM_CRYPTO_PROVIDER, 0) }
            .map_err(|_| INVALID)?;
        let provider = Self(provider);
        let flags = property(NCRYPT_HANDLE(provider.0 .0), NCRYPT_IMPL_TYPE_PROPERTY)?;
        if u32_from_slice(&flags)? & NCRYPT_IMPL_HARDWARE_FLAG == 0 {
            return Err(INVALID);
        }
        Ok(provider)
    }

    fn lookup(&self, name: &[u16]) -> Result<Option<PrivateKey>, IdentityError> {
        let mut key = NCRYPT_KEY_HANDLE::default();
        match unsafe {
            NCryptOpenKey(
                self.0,
                &mut key,
                PCWSTR(name.as_ptr()),
                CERT_KEY_SPEC(0),
                NCRYPT_SILENT_FLAG,
            )
        } {
            Ok(()) => Ok(Some(PrivateKey(key))),
            Err(error) if error.code().0 as u32 == MISSING_KEY => Ok(None),
            Err(_) => Err(INVALID),
        }
    }

    fn create(&self, name: &[u16]) -> Result<PrivateKey, IdentityError> {
        let mut key = NCRYPT_KEY_HANDLE::default();
        unsafe {
            NCryptCreatePersistedKey(
                self.0,
                &mut key,
                NCRYPT_ECDSA_P256_ALGORITHM,
                PCWSTR(name.as_ptr()),
                CERT_KEY_SPEC(0),
                NCRYPT_FLAGS(0),
            )
        }
        .map_err(|_| INVALID)?;
        let key = PrivateKey(key);
        let handle = NCRYPT_HANDLE(key.0 .0);
        unsafe {
            NCryptSetProperty(
                handle,
                NCRYPT_EXPORT_POLICY_PROPERTY,
                &0u32.to_le_bytes(),
                NCRYPT_PERSIST_FLAG,
            )
            .map_err(|_| INVALID)?;
            let policy = NCRYPT_UI_POLICY {
                dwVersion: 1,
                dwFlags: CONSENT,
                pszCreationTitle: w!("Aleph local enrollment"),
                pszFriendlyName: w!("Aleph Shell operator key"),
                pszDescription: w!("Verify local consent for Aleph Shell enrollment"),
            };
            let policy = std::slice::from_raw_parts(
                std::ptr::addr_of!(policy).cast(),
                size_of::<NCRYPT_UI_POLICY>(),
            );
            NCryptSetProperty(
                handle,
                NCRYPT_UI_POLICY_PROPERTY,
                policy,
                NCRYPT_PERSIST_FLAG,
            )
            .map_err(|_| INVALID)?;
            NCryptFinalizeKey(key.0, NCRYPT_SILENT_FLAG).map_err(|_| INVALID)?;
        }
        Ok(key)
    }
}

struct PrivateKey(NCRYPT_KEY_HANDLE);

impl PrivateKey {
    fn public_key(&self) -> Result<[u8; 65], IdentityError> {
        let handle = NCRYPT_HANDLE(self.0 .0);
        let export = property(handle, NCRYPT_EXPORT_POLICY_PROPERTY)?;
        let ui = property(handle, NCRYPT_UI_POLICY_PROPERTY)?;
        if u32_from_slice(&export)? != 0
            || u32_from_slice(&ui)? != 1
            || u32_from_slice(ui.get(4..).ok_or(INVALID)?)? & CONSENT != CONSENT
        {
            return Err(INVALID);
        }
        let mut blob = [0u8; 72];
        let mut size = 0;
        unsafe {
            NCryptExportKey(
                self.0,
                None,
                BCRYPT_ECCPUBLIC_BLOB,
                None,
                Some(&mut blob),
                &mut size,
                NCRYPT_SILENT_FLAG,
            )
        }
        .map_err(|_| INVALID)?;
        if size != blob.len() as u32
            || u32_from_slice(&blob)? != BCRYPT_ECDSA_PUBLIC_P256_MAGIC
            || u32_from_slice(&blob[4..])? != 32
        {
            return Err(INVALID);
        }
        let mut public = [4; 65];
        public[1..].copy_from_slice(&blob[8..]);
        Ok(public)
    }
}

impl Drop for PrivateKey {
    fn drop(&mut self) {
        let _ = unsafe { NCryptFreeObject(NCRYPT_HANDLE(self.0 .0)) };
    }
}

fn property(handle: NCRYPT_HANDLE, name: PCWSTR) -> Result<Vec<u8>, IdentityError> {
    let mut bytes = 0;
    let flags = OBJECT_SECURITY_INFORMATION(NCRYPT_SILENT_FLAG.0);
    unsafe { NCryptGetProperty(handle, name, None, &mut bytes, flags) }.map_err(|_| INVALID)?;
    if !(4..=4096).contains(&bytes) {
        return Err(INVALID);
    }
    let mut memory = vec![0; bytes as usize];
    unsafe { NCryptGetProperty(handle, name, Some(&mut memory), &mut bytes, flags) }
        .map_err(|_| INVALID)?;
    if bytes as usize != memory.len() {
        return Err(INVALID);
    }
    Ok(memory)
}

fn u32_from_slice(bytes: &[u8]) -> Result<u32, IdentityError> {
    Ok(u32::from_le_bytes(
        bytes
            .get(..4)
            .ok_or(INVALID)?
            .try_into()
            .map_err(|_| INVALID)?,
    ))
}

fn append_der_integer(der: &mut Vec<u8>, raw: &[u8]) -> Result<(), IdentityError> {
    let first = raw.iter().position(|&b| b != 0).ok_or(INVALID)?;
    let value = &raw[first..];
    let signed_pad = value[0] >= 0x80;
    der.extend_from_slice(&[0x02, (value.len() + usize::from(signed_pad)) as u8]);
    if signed_pad {
        der.push(0);
    }
    der.extend_from_slice(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_auth_identity_windows_converts_unsigned_cng_scalars_to_canonical_der() {
        let mut der = Vec::new();
        append_der_integer(&mut der, &[0, 0x80, 0x25]).unwrap();
        append_der_integer(&mut der, &[0, 0x7f, 0x25]).unwrap();
        assert_eq!(der, [2, 3, 0, 0x80, 0x25, 2, 2, 0x7f, 0x25]);
        assert_eq!(append_der_integer(&mut der, &[0; 32]), Err(INVALID));
    }
}
