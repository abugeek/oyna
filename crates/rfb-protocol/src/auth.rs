//! RFB Security Type 2 (VNC DES) and Security Type 30 (Apple Remote Desktop DH + AES-128).

use aes::Aes128;
use aes::cipher::{BlockEncrypt, KeyInit};
use des::Des;
use md5::{Digest, Md5};
use num_bigint::BigUint;
use rand::RngCore;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::RfbError;

#[inline]
pub fn reverse_bits(b: u8) -> u8 {
    b.reverse_bits()
}

/// Computes standard 16-byte VNC DES authentication response for a given challenge and password.
pub fn compute_vnc_response(challenge: &[u8; 16], password: &str) -> Result<[u8; 16], RfbError> {
    let mut key = [0u8; 8];
    for (i, byte) in password.as_bytes().iter().take(8).enumerate() {
        if let Some(slot) = key.get_mut(i) {
            *slot = reverse_bits(*byte);
        }
    }

    let cipher = Des::new_from_slice(&key)
        .map_err(|e| RfbError::AuthFailed(format!("DES key init failed: {e}")))?;

    let mut block1 = des::cipher::generic_array::GenericArray::clone_from_slice(&challenge[0..8]);
    let mut block2 = des::cipher::generic_array::GenericArray::clone_from_slice(&challenge[8..16]);
    cipher.encrypt_block(&mut block1);
    cipher.encrypt_block(&mut block2);

    let mut response = [0u8; 16];
    response[0..8].copy_from_slice(&block1);
    response[8..16].copy_from_slice(&block2);
    Ok(response)
}

pub async fn authenticate_vnc_des<S>(stream: &mut S, password: &str) -> Result<(), RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut challenge = [0u8; 16];
    stream.read_exact(&mut challenge).await?;

    let response = compute_vnc_response(&challenge, password)?;
    stream.write_all(&response).await?;
    stream.flush().await?;
    Ok(())
}

pub async fn authenticate_apple_ard<S>(
    stream: &mut S,
    username: &str,
    password: &str,
) -> Result<(), RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let generator = stream.read_u16().await?;
    let key_len = stream.read_u16().await? as usize;
    if key_len == 0 || key_len > 1024 {
        return Err(RfbError::AuthFailed(format!(
            "Invalid ARD DH key length: {key_len}"
        )));
    }

    let mut prime_bytes = vec![0u8; key_len];
    let mut server_pub_bytes = vec![0u8; key_len];
    stream.read_exact(&mut prime_bytes).await?;
    stream.read_exact(&mut server_pub_bytes).await?;

    let mut priv_bytes = vec![0u8; key_len];
    rand::thread_rng().fill_bytes(&mut priv_bytes);
    let mut rand_pad = [0u8; 128];
    rand::thread_rng().fill_bytes(&mut rand_pad);

    let (credentials_block, client_pub_padded) = build_ard_auth_payload(
        generator,
        &prime_bytes,
        &server_pub_bytes,
        &priv_bytes,
        username,
        password,
        &rand_pad,
    )?;

    stream.write_all(&credentials_block).await?;
    stream.write_all(&client_pub_padded).await?;
    stream.flush().await?;
    Ok(())
}

pub fn build_ard_auth_payload(
    generator: u16,
    prime_bytes: &[u8],
    server_pub_bytes: &[u8],
    priv_bytes: &[u8],
    username: &str,
    password: &str,
    random_fill: &[u8; 128],
) -> Result<([u8; 128], Vec<u8>), RfbError> {
    let p = BigUint::from_bytes_be(prime_bytes);
    if p <= BigUint::from(1u8) {
        return Err(RfbError::AuthFailed(format!(
            "Invalid ARD DH modulus ({} bytes)",
            prime_bytes.len()
        )));
    }
    if generator < 2 {
        return Err(RfbError::AuthFailed(format!(
            "Invalid ARD DH generator: {generator}"
        )));
    }
    let key_len = prime_bytes.len();
    let g = BigUint::from(generator);
    let server_pub = BigUint::from_bytes_be(server_pub_bytes);
    let b = BigUint::from_bytes_be(priv_bytes);

    let client_pub = g.modpow(&b, &p);
    let shared_secret = server_pub.modpow(&b, &p);

    let secret_padded = pad_be_bytes(&shared_secret.to_bytes_be(), key_len);
    let client_pub_padded = pad_be_bytes(&client_pub.to_bytes_be(), key_len);

    let mut hasher = Md5::new();
    hasher.update(&secret_padded);
    let aes_key = hasher.finalize();

    let mut credentials_block = *random_fill;

    let user_bytes = username.as_bytes();
    let user_copy_len = user_bytes.len().min(63);
    if let (Some(dst), Some(src)) = (
        credentials_block.get_mut(..user_copy_len),
        user_bytes.get(..user_copy_len),
    ) {
        dst.copy_from_slice(src);
    }
    if let Some(slot) = credentials_block.get_mut(user_copy_len) {
        *slot = 0;
    }

    let pass_bytes = password.as_bytes();
    let pass_copy_len = pass_bytes.len().min(63);
    if let (Some(dst), Some(src)) = (
        credentials_block.get_mut(64..64 + pass_copy_len),
        pass_bytes.get(..pass_copy_len),
    ) {
        dst.copy_from_slice(src);
    }
    if let Some(slot) = credentials_block.get_mut(64 + pass_copy_len) {
        *slot = 0;
    }

    let cipher = Aes128::new(&aes_key);
    for chunk in credentials_block.as_chunks_mut::<16>().0 {
        let block = aes::cipher::generic_array::GenericArray::from_mut_slice(chunk);
        cipher.encrypt_block(block);
    }

    Ok((credentials_block, client_pub_padded))
}

pub fn pad_be_bytes(raw: &[u8], target_len: usize) -> Vec<u8> {
    if raw.len() >= target_len {
        raw.get(raw.len() - target_len..)
            .map(<[u8]>::to_vec)
            .unwrap_or_default()
    } else {
        let mut out = vec![0u8; target_len];
        if let Some(dst) = out.get_mut(target_len - raw.len()..) {
            dst.copy_from_slice(raw);
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn test_reverse_bits_for_vnc_des() {
        assert_eq!(reverse_bits(0b1000_0000), 0b0000_0001);
        assert_eq!(reverse_bits(0b1101_0010), 0b0100_1011);
    }

    #[test]
    fn test_ard_rejects_zero_modulus() {
        let err = build_ard_auth_payload(
            2,
            &[0u8; 128],
            &[2u8; 128],
            &[3u8; 128],
            "macuser",
            "secret123",
            &[0xAA; 128],
        )
        .expect_err("zero DH modulus must be rejected");
        assert!(matches!(err, RfbError::AuthFailed(_)), "got {err:?}");
    }

    #[test]
    fn test_ard_payload_framing() {
        let prime = vec![0xFFu8; 128];
        let server_pub = vec![0x02u8; 128];
        let priv_key = vec![0x03u8; 128];
        let fill = [0xAAu8; 128];
        let (cred, pub_key) = build_ard_auth_payload(
            2,
            &prime,
            &server_pub,
            &priv_key,
            "macuser",
            "secret123",
            &fill,
        )
        .expect("payload");
        assert_eq!(cred.len(), 128);
        assert_eq!(pub_key.len(), 128);
    }
}
