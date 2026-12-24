use std::io;

use dcd_compat::encoding::hex;
use ring::rand::{SecureRandom, SystemRandom};

/// So many random bytes as hexadecimal digits.
pub(crate) fn random_hex(bytes: usize) -> io::Result<String> {
    let mut random = vec![0; bytes];
    let filled = SystemRandom::new().fill(&mut random);
    filled.map_err(|_| io::Error::other("no random numbers"))?;
    Ok(hex(&random))
}
