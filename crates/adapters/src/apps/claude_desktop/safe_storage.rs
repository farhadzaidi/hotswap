//! Electron's safe storage as the desktop app uses it on macOS: `v10`, then AES-128-CBC with an IV of
//! 16 spaces, under a key derived from the app's Keychain password.

use aes::Aes128;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit};
use hotswap_core::secret::Secret;
use hotswap_engine::ports::PortError;
use sha1::Sha1;

const PREFIX: &[u8] = b"v10";
const SALT: &[u8] = b"saltysalt";
const ITERATIONS: u32 = 1003;
/// AES-128's key and block size, in bytes.
const KEY_LEN: usize = 16;
const IV: [u8; KEY_LEN] = [b' '; KEY_LEN];

pub(super) struct SafeStorage {
    key: Secret<[u8; KEY_LEN]>,
}

impl SafeStorage {
    pub(super) fn from_password(password: &[u8]) -> Self {
        Self {
            key: Secret::new(pbkdf2::pbkdf2_hmac_array::<Sha1, KEY_LEN>(password, SALT, ITERATIONS)),
        }
    }

    /// hotswap only decrypts; tests encrypt to build the app's values.
    #[cfg(test)]
    pub(super) fn encrypt(&self, plaintext: &[u8]) -> Vec<u8> {
        use cbc::cipher::BlockModeEncrypt;
        let ciphertext = cbc::Encryptor::<Aes128>::new(&(*self.key.expose()).into(), &IV.into())
            .encrypt_padded_vec::<Pkcs7>(plaintext);
        [PREFIX, &ciphertext].concat()
    }

    pub(super) fn decrypt(&self, sealed: &[u8]) -> Result<Secret<Vec<u8>>, PortError> {
        let ciphertext = sealed
            .strip_prefix(PREFIX)
            .ok_or_else(|| PortError::new("a desktop app value isn't in the v10 format"))?;
        cbc::Decryptor::<Aes128>::new(&(*self.key.expose()).into(), &IV.into())
            .decrypt_padded_vec::<Pkcs7>(ciphertext)
            .map(Secret::new)
            .map_err(|_| PortError::new("a desktop app value didn't decrypt; the safe-storage password may be wrong"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made outside this code with
    /// `openssl enc -aes-128-cbc -K <key> -iv 20202020202020202020202020202020`, where the key is
    /// PBKDF2-HMAC-SHA1 of "peanuts" with salt "saltysalt", 1003 iterations, and 16 bytes.
    const KNOWN: &str = "e189ccc98c7aa173f8a535ae6590c957c1a467f814209345d709e10b97ba4af4";

    fn known() -> Vec<u8> {
        let hex = KNOWN.as_bytes();
        let mut bytes = PREFIX.to_vec();
        bytes.extend(
            hex.chunks(2)
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()),
        );
        bytes
    }

    #[test]
    fn a_value_encrypted_elsewhere_decrypts() {
        let storage = SafeStorage::from_password(b"peanuts");
        assert_eq!(storage.decrypt(&known()).unwrap().expose(), b"{\"token\":\"sk-ant-1\"}");
    }

    #[test]
    fn encrypting_matches_the_known_answer() {
        let storage = SafeStorage::from_password(b"peanuts");
        assert_eq!(storage.encrypt(b"{\"token\":\"sk-ant-1\"}"), known());
    }

    #[test]
    fn the_wrong_password_fails_to_decrypt() {
        let sealed = SafeStorage::from_password(b"right").encrypt(b"some plaintext");
        assert!(SafeStorage::from_password(b"wrong").decrypt(&sealed).is_err());
    }

    #[test]
    fn a_value_without_the_prefix_is_refused() {
        let storage = SafeStorage::from_password(b"p");
        assert!(storage.decrypt(b"v11abcdefabcdefab").is_err());
    }
}
