//! A credential value confined to the usage subsystem.

/// Wipe only the live bytes in this allocation at drop. Earlier allocations
/// released by growth and copies made by parsers are outside this guarantee.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SecretBuffer(pub(crate) Vec<u8>);

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Secret(SecretBuffer);

impl Secret {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self(SecretBuffer(bytes))
    }

    pub(crate) fn expose(&self) -> &[u8] {
        let SecretBuffer(bytes) = &self.0;
        bytes
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Secret({} bytes)", self.expose().len())
    }
}

impl Drop for SecretBuffer {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // SAFETY: `byte` is a valid, exclusive reference into the buffer.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shows_only_the_length() {
        let secret = Secret::new(b"sk-very-secret".to_vec());
        assert_eq!(format!("{secret:?}"), "Secret(14 bytes)");
    }
}
