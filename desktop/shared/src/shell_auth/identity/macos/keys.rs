mod authentication;
#[cfg(feature = "local-shell-auth")]
pub(in crate::shell_auth::identity) mod local;

use authentication::Authentication;
use std::sync::Mutex;

use core_foundation::base::{CFTypeRef, TCFType};
use core_foundation::boolean::kCFBooleanTrue;
use core_foundation::data::CFData;
use core_foundation::number::CFNumber;

use super::{data, dictionary, Owned};
use crate::shell_auth::identity::IdentityError;

const INVALID: IdentityError = IdentityError::KeyUnavailable;
const ITEM_NOT_FOUND: i32 = -25300;
const USER_PRESENCE: usize = 1;
const PRIVATE_KEY_USAGE: usize = 1 << 30;
static KEYCHAIN: Mutex<()> = Mutex::new(());

pub(in crate::shell_auth::identity) struct Key {
    tag: [u8; 32],
    public: [u8; 65],
}

impl Key {
    pub(in crate::shell_auth::identity) fn open_for_account(
        account: [u8; 32],
        allow_creation: bool,
    ) -> Result<Self, IdentityError> {
        let _guard = KEYCHAIN.lock().map_err(|_| INVALID)?;
        let tag = super::fingerprint("macos-enrollment-key", &[&account]);
        let private = match lookup(&tag, None)? {
            Some(private) => private,
            None if !allow_creation => return Err(INVALID),
            None => create(&tag).or_else(|_| lookup(&tag, None)?.ok_or(INVALID))?,
        };
        let public = public_key(&private)?;
        Ok(Self { tag, public })
    }

    pub(in crate::shell_auth::identity) fn public_key(&self) -> Result<[u8; 65], IdentityError> {
        self.current(None)?;
        Ok(self.public)
    }

    pub(in crate::shell_auth::identity) fn sign(
        &self,
        challenge: &crate::shell_auth::enrollment::EnrollmentChallenge,
        message: &[u8],
        deadline: std::time::Instant,
        current: impl Fn() -> bool + Sync,
    ) -> Result<Vec<u8>, IdentityError> {
        Authentication::run(challenge, deadline, current, |context| {
            let private = self.current(Some(context))?;
            let signature = sign_message(&private, message)?;
            self.current(None)?;
            Ok(signature)
        })
    }

    pub(in crate::shell_auth::identity) fn invalidate(self) -> Result<(), IdentityError> {
        let _guard = KEYCHAIN.lock().map_err(|_| INVALID)?;
        let private = self.current(None)?;
        let query = dictionary(
            &[
                (unsafe { kSecValueRef }, private.0),
                (
                    unsafe { kSecUseDataProtectionKeychain },
                    unsafe { kCFBooleanTrue }.cast(),
                ),
                (unsafe { kSecUseAuthenticationUI }, unsafe {
                    kSecUseAuthenticationUIFail
                }),
            ],
            INVALID,
        )?;
        if unsafe { SecItemDelete(query.0) } != 0 || lookup(&self.tag, None)?.is_some() {
            return Err(INVALID);
        }
        Ok(())
    }

    fn current(&self, context: Option<&Authentication>) -> Result<Owned, IdentityError> {
        let private = lookup(&self.tag, context)?.ok_or(INVALID)?;
        if public_key(&private)? != self.public {
            return Err(INVALID);
        }
        Ok(private)
    }
}

fn lookup(
    tag: &[u8; 32],
    context: Option<&Authentication>,
) -> Result<Option<Owned>, IdentityError> {
    let tag = CFData::from_buffer(tag);
    let query = unsafe {
        let mut fields = vec![
            (kSecClass, kSecClassKey),
            (kSecAttrApplicationTag, tag.as_CFTypeRef()),
            (kSecAttrKeyClass, kSecAttrKeyClassPrivate),
            (kSecAttrKeyType, kSecAttrKeyTypeECSECPrimeRandom),
            (kSecUseDataProtectionKeychain, kCFBooleanTrue.cast()),
            (kSecReturnRef, kCFBooleanTrue.cast()),
        ];
        if let Some(context) = context {
            fields.push((kSecUseAuthenticationContext, context.as_ptr()));
        } else {
            fields.push((kSecUseAuthenticationUI, kSecUseAuthenticationUIFail));
        }
        dictionary(&fields, INVALID)?
    };
    let mut private = std::ptr::null();
    match unsafe { SecItemCopyMatching(query.0, &mut private) } {
        0 => Owned::get(private, INVALID).map(Some),
        ITEM_NOT_FOUND => Ok(None),
        _ => Err(INVALID),
    }
}

fn create(tag: &[u8; 32]) -> Result<Owned, IdentityError> {
    let tag = CFData::from_buffer(tag);
    unsafe {
        generate(
            &[
                (kSecAttrIsPermanent, kCFBooleanTrue.cast()),
                (kSecAttrApplicationTag, tag.as_CFTypeRef()),
            ],
            (kSecUseDataProtectionKeychain, kCFBooleanTrue.cast()),
        )
    }
}

fn generate(
    extra: &[(CFTypeRef, CFTypeRef)],
    option: (CFTypeRef, CFTypeRef),
) -> Result<Owned, IdentityError> {
    let size = CFNumber::from(256i32);
    let access = enrollment_access()?;
    let attributes = unsafe {
        let mut fields = extra.to_vec();
        fields.push((kSecAttrAccessControl, access.0));
        let private = dictionary(&fields, INVALID)?;
        dictionary(
            &[
                (kSecAttrKeyType, kSecAttrKeyTypeECSECPrimeRandom),
                (kSecAttrKeySizeInBits, size.as_CFTypeRef()),
                (kSecAttrTokenID, kSecAttrTokenIDSecureEnclave),
                option,
                (kSecPrivateKeyAttrs, private.0),
            ],
            INVALID,
        )?
    };
    Owned::get(
        unsafe { SecKeyCreateRandomKey(attributes.0, std::ptr::null_mut()) },
        INVALID,
    )
}

fn sign_message(private: &Owned, message: &[u8]) -> Result<Vec<u8>, IdentityError> {
    let message = CFData::from_buffer(message);
    let signature = Owned::get(
        unsafe {
            SecKeyCreateSignature(
                private.0,
                kSecKeyAlgorithmECDSASignatureMessageX962SHA256,
                message.as_CFTypeRef(),
                std::ptr::null_mut(),
            )
        },
        INVALID,
    )?;
    data(signature.0)
        .filter(|bytes| (8..=72).contains(&bytes.len()))
        .ok_or(INVALID)
}

fn enrollment_access() -> Result<Owned, IdentityError> {
    Owned::get(
        unsafe {
            SecAccessControlCreateWithFlags(
                std::ptr::null(),
                kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                USER_PRESENCE | PRIVATE_KEY_USAGE,
                std::ptr::null_mut(),
            )
        },
        INVALID,
    )
}

fn public_key(private: &Owned) -> Result<[u8; 65], IdentityError> {
    let attrs = Owned::get(unsafe { SecKeyCopyAttributes(private.0) }, INVALID)?;
    let expected_access = enrollment_access()?;
    let protected = unsafe {
        let token =
            core_foundation::dictionary::CFDictionaryGetValue(attrs.0.cast(), kSecAttrTokenID);
        let access = core_foundation::dictionary::CFDictionaryGetValue(
            attrs.0.cast(),
            kSecAttrAccessControl,
        );
        !token.is_null()
            && core_foundation::base::CFEqual(token, kSecAttrTokenIDSecureEnclave) != 0
            && !access.is_null()
            && core_foundation::base::CFEqual(access, expected_access.0) != 0
    };
    if !protected {
        return Err(INVALID);
    }
    let public = Owned::get(unsafe { SecKeyCopyPublicKey(private.0) }, INVALID)?;
    let exported = Owned::get(
        unsafe { SecKeyCopyExternalRepresentation(public.0, std::ptr::null_mut()) },
        INVALID,
    )?;
    let bytes: [u8; 65] = data(exported.0)
        .ok_or(INVALID)?
        .try_into()
        .map_err(|_| INVALID)?;
    if bytes[0] != 4 {
        return Err(INVALID);
    }
    Ok(bytes)
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecAccessControlCreateWithFlags(
        allocator: CFTypeRef,
        protection: CFTypeRef,
        flags: usize,
        error: *mut CFTypeRef,
    ) -> CFTypeRef;
    fn SecItemCopyMatching(query: CFTypeRef, result: *mut CFTypeRef) -> i32;
    fn SecItemDelete(query: CFTypeRef) -> i32;
    fn SecKeyCreateRandomKey(attributes: CFTypeRef, error: *mut CFTypeRef) -> CFTypeRef;
    fn SecKeyCopyAttributes(key: CFTypeRef) -> CFTypeRef;
    fn SecKeyCopyPublicKey(key: CFTypeRef) -> CFTypeRef;
    fn SecKeyCopyExternalRepresentation(key: CFTypeRef, error: *mut CFTypeRef) -> CFTypeRef;
    fn SecKeyCreateSignature(
        key: CFTypeRef,
        algorithm: CFTypeRef,
        message: CFTypeRef,
        error: *mut CFTypeRef,
    ) -> CFTypeRef;
    static kSecAttrAccessControl: CFTypeRef;
    static kSecAttrAccessibleWhenUnlockedThisDeviceOnly: CFTypeRef;
    static kSecAttrApplicationTag: CFTypeRef;
    static kSecAttrIsPermanent: CFTypeRef;
    static kSecAttrKeyClass: CFTypeRef;
    static kSecAttrKeyClassPrivate: CFTypeRef;
    static kSecAttrKeySizeInBits: CFTypeRef;
    static kSecAttrKeyType: CFTypeRef;
    static kSecAttrKeyTypeECSECPrimeRandom: CFTypeRef;
    static kSecAttrTokenID: CFTypeRef;
    static kSecAttrTokenIDSecureEnclave: CFTypeRef;
    static kSecClass: CFTypeRef;
    static kSecClassKey: CFTypeRef;
    static kSecKeyAlgorithmECDSASignatureMessageX962SHA256: CFTypeRef;
    static kSecPrivateKeyAttrs: CFTypeRef;
    static kSecReturnRef: CFTypeRef;
    static kSecUseAuthenticationContext: CFTypeRef;
    static kSecUseAuthenticationUI: CFTypeRef;
    static kSecUseAuthenticationUIFail: CFTypeRef;
    static kSecUseDataProtectionKeychain: CFTypeRef;
    static kSecValueRef: CFTypeRef;
}
