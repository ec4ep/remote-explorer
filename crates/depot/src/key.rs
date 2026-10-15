//! The depot's own signing key (H7): created once in the data directory, never overwritten, and
//! never leaves it. Devices pin its public half.
use cpfs_identity_crypto::Identity;
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::Path,
};

pub const KEY_FILE: &str = "depot.key";

/// Reads `dir/depot.key`, or creates it once (`create_new`: an existing file is never replaced).
pub fn load_or_create_key(dir: &Path) -> Result<Identity, String> {
    let path = dir.join(KEY_FILE);
    match fs::File::open(&path) {
        Ok(mut file) => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)
                .map_err(|e| format!("{KEY_FILE}: {e}"))?;
            let bytes: [u8; 64] = bytes
                .try_into()
                .map_err(|_| format!("{KEY_FILE}: not 64 bytes"))?;
            let (signing, exchange) = bytes.split_at(32);
            Ok(Identity::from_secrets(
                signing.try_into().map_err(|_| KEY_FILE.to_owned())?,
                exchange.try_into().map_err(|_| KEY_FILE.to_owned())?,
            ))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let identity = Identity::generate().map_err(|e| format!("key: {e}"))?;
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options
                .open(&path)
                .map_err(|e| format!("{KEY_FILE}: {e}"))?;
            file.write_all(&*identity.export_secrets())
                .and_then(|()| file.sync_all())
                .map_err(|e| format!("{KEY_FILE}: {e}"))?;
            Ok(identity)
        }
        Err(e) => Err(format!("{KEY_FILE}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_created_once_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_create_key(dir.path()).unwrap();
        let again = load_or_create_key(dir.path()).unwrap();
        assert_eq!(first.public(), again.public());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let other = tempfile::tempdir().unwrap();
        fs::File::create_new(other.path().join(KEY_FILE))
            .unwrap()
            .write_all(b"short")
            .unwrap();
        assert!(load_or_create_key(other.path()).is_err());
    }
}
