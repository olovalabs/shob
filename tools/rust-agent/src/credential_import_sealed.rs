use std::io::{self, Read};

use anyhow::{Result, anyhow, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::{aead, hkdf};
use zeroize::Zeroizing;

const MASTER_BYTES: usize = 32;
const MASTER_BASE64_BYTES: usize = MASTER_BYTES.div_ceil(3) * 4;
const MASTER_DECODE_BUFFER: usize = MASTER_BASE64_BYTES / 4 * 3;
const SALT_BYTES: usize = 16;
const SALT_BASE64_BYTES: usize = SALT_BYTES.div_ceil(3) * 4;
const DERIVED_BYTES: usize = 32 + aead::NONCE_LEN;
const INFO: &[u8] = b"omp credential v1";

pub(super) struct UnlockKey(Zeroizing<[u8; MASTER_DECODE_BUFFER]>);

impl UnlockKey {
    pub(super) fn read(input: &mut dyn Read) -> Result<Self> {
        let mut encoded = Zeroizing::new([0; MASTER_BASE64_BYTES + 1]);
        let mut len = 0;
        let mut byte = Zeroizing::new([0]);
        loop {
            match input.read(&mut *byte) {
                Ok(0) => break,
                Ok(_) if byte[0] == b'\n' => break,
                Ok(_) => {
                    ensure!(len < encoded.len(), "invalid credential unlock key");
                    encoded[len] = byte[0];
                    len += 1;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(anyhow!("could not read credential unlock key")),
            }
        }
        let encoded = encoded[..len]
            .strip_suffix(b"\r")
            .unwrap_or(&encoded[..len]);
        ensure!(
            encoded.len() == MASTER_BASE64_BYTES,
            "invalid credential unlock key"
        );
        let mut decoded = Zeroizing::new([0; MASTER_DECODE_BUFFER]);
        ensure!(
            STANDARD.decode_slice(encoded, &mut *decoded).ok() == Some(MASTER_BYTES),
            "invalid credential unlock key"
        );
        Ok(Self(decoded))
    }

    pub(super) fn open(
        &self,
        data: &[u8],
        salt: &[u8],
        max_plaintext: usize,
    ) -> Result<Zeroizing<Vec<u8>>> {
        // v1 stores base64(salt) and base64(ciphertext || GCM tag), with no AAD.
        // The v1 envelope authenticates the payload, not the surrounding SQLite columns.
        let error = || anyhow!("could not authenticate a sealed credential row");
        let mut row_salt = [0; SALT_BASE64_BYTES / 4 * 3];
        if salt.len() != SALT_BASE64_BYTES
            || STANDARD.decode_slice(salt, &mut row_salt).ok() != Some(SALT_BYTES)
            || data.len() > (max_plaintext + aead::AES_256_GCM.tag_len()).div_ceil(3) * 4
        {
            return Err(error());
        }
        let mut plaintext = Zeroizing::new(STANDARD.decode(data).map_err(|_| error())?);
        if plaintext.len() > max_plaintext + aead::AES_256_GCM.tag_len() {
            return Err(error());
        }
        let mut material = Zeroizing::new([0; DERIVED_BYTES]);
        hkdf::Salt::new(hkdf::HKDF_SHA256, &row_salt[..SALT_BYTES])
            .extract(&self.0[..MASTER_BYTES])
            .expand(&[INFO], OutputLength)
            .and_then(|output| output.fill(&mut *material))
            .map_err(|_| error())?;
        let (key, nonce) = material.split_at(32);
        let key = aead::LessSafeKey::new(
            aead::UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| error())?,
        );
        let nonce = aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| error())?;
        let len = key
            .open_in_place(nonce, aead::Aad::empty(), plaintext.as_mut_slice())
            .map_err(|_| error())?
            .len();
        plaintext.truncate(len);
        Ok(plaintext)
    }
}

struct OutputLength;

impl hkdf::KeyType for OutputLength {
    fn len(&self) -> usize {
        DERIVED_BYTES
    }
}
