//! One bounded read of a source's credentials file. Blocking: it runs on a
//! reader thread the worker caps, never on the scheduler thread.

use std::io::Read;
use std::os::unix::fs::MetadataExt;

use crate::credentials::{ParseFailure, ParsedCredentials};
use crate::limits::MAX_CREDENTIAL_FILE_BYTES;
use crate::model::ReadFailure;
use crate::secret::SecretBuffer;
use crate::source::SourceLocator;

/// What reading a source found.
#[derive(Debug, Clone)]
pub(crate) enum ReadResult {
    /// No credentials file (or no directory).
    Missing,
    Parsed(ParsedCredentials),
    Failed(ReadFailure),
}

/// The server supplies a token only for the active Claude directory.
pub enum ClaudeLogin {
    File,
    Token(Vec<u8>),
    HelperFailed,
    ApiKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SavedLogin {
    Current,
    AbsentOrExpired,
    Unavailable,
}

impl ReadResult {
    pub(crate) fn active_login(&self) -> SavedLogin {
        // An expired access token alone does not end the login: Claude renews it.
        let end = match self {
            Self::Parsed(ParsedCredentials::Usable(c)) => c.login_ends_at,
            Self::Parsed(ParsedCredentials::MissingProfileScope(end)) => *end,
            Self::Missing | Self::Parsed(ParsedCredentials::LoggedOut) => {
                return SavedLogin::AbsentOrExpired;
            }
            _ => return SavedLogin::Unavailable,
        };
        if end.is_none_or(|t| t > std::time::SystemTime::now()) {
            SavedLogin::Current
        } else {
            SavedLogin::AbsentOrExpired
        }
    }

    pub(crate) fn with_login(self, login: ClaudeLogin) -> Self {
        Self::Parsed(match login {
            ClaudeLogin::File => return self,
            ClaudeLogin::Token(bytes) => crate::credentials::external_claude(bytes),
            ClaudeLogin::HelperFailed => ParsedCredentials::HelperFailed,
            ClaudeLogin::ApiKey => ParsedCredentials::ApiKey,
        })
    }
}

/// Check whether Claude can use its saved login, renewing it if needed.
pub fn active_claude_login(directory: std::path::PathBuf) -> SavedLogin {
    read_source(&SourceLocator {
        provider: crate::Provider::Claude,
        directory,
    })
    .active_login()
}

/// Reads and parses `locator`'s credentials file. A symlink is followed; the
/// object opened must be a regular file owned by this user, checked on the
/// opened object itself, and a FIFO or device there is refused without
/// blocking on it.
pub(crate) fn read_source(locator: &SourceLocator) -> ReadResult {
    // A locator can also come from a caller outside the discovery code.
    // Never let a relative login depend on the reader's working directory.
    if !locator.directory.is_absolute() {
        return ReadResult::Failed(ReadFailure::Io(std::io::ErrorKind::InvalidInput));
    }
    let bytes = match read_owned(&locator.credentials_path(), MAX_CREDENTIAL_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(ReadFailure::Io(std::io::ErrorKind::NotFound)) => return ReadResult::Missing,
        Err(reason) => return ReadResult::Failed(reason),
    };
    match crate::credentials::parse(locator.provider, &bytes.0) {
        Ok(parsed) => ReadResult::Parsed(parsed),
        Err(ParseFailure::NotJson) => ReadResult::Failed(ReadFailure::NotJson),
    }
}

fn check_owner(uid: u32) -> Result<(), ReadFailure> {
    if uid != shepr_platform::effective_uid() {
        return Err(ReadFailure::WrongOwner);
    }
    Ok(())
}

/// Only consume files owned by the running user, including agy inputs
/// copied into a probe. Check the opened file so a rename cannot swap it.
pub(crate) fn read_owned(path: &std::path::Path, limit: u64) -> Result<SecretBuffer, ReadFailure> {
    let io = |error: std::io::Error| ReadFailure::Io(error.kind());
    let file = shepr_platform::open_regular_file(path)
        .map_err(io)?
        .map_err(|_| ReadFailure::NotRegular)?;
    check_owner(file.metadata().map_err(io)?.uid())?;
    let mut bytes = SecretBuffer(Vec::new());
    file.take(limit + 1).read_to_end(&mut bytes.0).map_err(io)?;
    if bytes.0.len() as u64 > limit {
        return Err(ReadFailure::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Provider;

    #[test]
    fn relative_login_is_unavailable_even_if_the_file_is_missing() {
        assert_eq!(
            active_claude_login("relative".into()),
            SavedLogin::Unavailable
        );
    }

    #[test]
    fn readable_by_another_owner_is_refused() {
        let uid = shepr_platform::effective_uid();
        assert_eq!(check_owner(uid), Ok(()));
        assert_eq!(check_owner(uid ^ 1), Err(ReadFailure::WrongOwner));
    }

    #[test]
    fn inference_and_profile_access_are_separate() {
        for (bytes, active) in [
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","expiresAt":0}}"#.as_slice(), false),
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","scopes":["user:inference"]}}"#.as_slice(), true),
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","scopes":["user:inference"],"expiresAt":0}}"#.as_slice(), false),
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","scopes":["user:profile"]}}"#.as_slice(), true),
            // An expired access token that Claude can still renew.
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","expiresAt":0,"refreshToken":"r","refreshTokenExpiresAt":99999999999999}}"#.as_slice(), true),
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","scopes":["user:inference"],"expiresAt":0,"refreshToken":"r","refreshTokenExpiresAt":99999999999999}}"#.as_slice(), true),
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","expiresAt":0,"refreshToken":"r"}}"#.as_slice(), true),
            // Nothing left to renew with.
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","expiresAt":0,"refreshToken":"r","refreshTokenExpiresAt":1}}"#.as_slice(), false),
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","expiresAt":0,"refreshToken":"","refreshTokenExpiresAt":99999999999999}}"#.as_slice(), false),
            (br#"{"claudeAiOauth":{"accessToken":"synthetic","expiresAt":0,"refreshToken":null}}"#.as_slice(), false),
        ] {
            let parsed=crate::credentials::parse(Provider::Claude,bytes).expect("fixture");
            assert_eq!(ReadResult::Parsed(parsed).active_login() == SavedLogin::Current, active);
        }
    }

    #[test]
    fn a_missing_file_a_fifo_and_a_torn_write_are_told_apart() {
        let scratch = shepr_test_support::ScratchDir::new("usage-reader");
        let locator = SourceLocator {
            provider: Provider::Codex,
            directory: scratch.join("codex"),
        };
        assert_eq!(
            read_source(&locator).active_login(),
            SavedLogin::AbsentOrExpired
        );
        assert!(matches!(read_source(&locator), ReadResult::Missing));

        std::fs::create_dir(&locator.directory).expect("directory");
        let path = locator.credentials_path();
        std::fs::write(&path, b"{\"tokens\": {\"access_tok").expect("torn file");
        assert!(matches!(
            read_source(&locator),
            ReadResult::Failed(ReadFailure::NotJson)
        ));
        assert_eq!(
            read_source(&locator).active_login(),
            SavedLogin::Unavailable
        );

        std::fs::remove_file(&path).expect("remove");
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).expect("path");
        // SAFETY: a NUL-terminated path; mkfifo touches no other memory.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        assert!(matches!(
            read_source(&locator),
            ReadResult::Failed(ReadFailure::NotRegular)
        ));
        assert_eq!(
            read_source(&locator).active_login(),
            SavedLogin::Unavailable
        );
    }

    #[test]
    fn a_well_formed_file_is_parsed() {
        let scratch = shepr_test_support::ScratchDir::new("usage-reader-ok");
        let locator = SourceLocator {
            provider: Provider::Claude,
            directory: scratch.path().to_path_buf(),
        };
        std::fs::write(
            locator.credentials_path(),
            br#"{"claudeAiOauth":{"accessToken":"t"}}"#,
        )
        .expect("write");
        assert!(matches!(
            read_source(&locator),
            ReadResult::Parsed(ParsedCredentials::Usable(_))
        ));
    }
}
