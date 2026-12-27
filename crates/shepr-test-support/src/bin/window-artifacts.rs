//! Hand raw snapshots to scripts/window.py, then release the brokkr lock.

use std::io::{self, Write};

#[expect(
    clippy::disallowed_methods,
    reason = "brokkr supplies numbered artifact paths only to this development tool"
)]
fn main() -> io::Result<()> {
    let mut out = io::stdout().lock();
    for index in 1..=4 {
        let key = format!("BROKKR_WITH_ARTIFACT_{index}");
        let path = std::env::var_os(&key).ok_or_else(|| io::Error::other(key))?;
        out.write_all(path.as_encoded_bytes())?;
        out.write_all(&[0])?;
    }
    Ok(())
}
