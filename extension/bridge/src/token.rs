//! Per-role tokens in `$WINSOL_HOME/<role>.token`: 32 random bytes as hex, created `0600` on
//! first start, compared in constant time.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Reads the token at `path`, creating it if it doesn't exist.
pub fn load_or_create(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Ok(s) => {
            let t = s.trim().to_string();
            if t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(t)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "token file is malformed",
                ))
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut raw = [0u8; 32];
            fs::File::open("/dev/urandom")?.read_exact(&mut raw)?;
            let t: String = raw.iter().map(|b| format!("{b:02x}")).collect();
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
            f.write_all(t.as_bytes())?;
            f.write_all(b"\n")?;
            Ok(t)
        }
        Err(e) => Err(e),
    }
}

/// Constant-time comparison (for equal lengths; different lengths are unequal).
pub fn equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn creates_then_reuses() {
        let dir = std::env::temp_dir().join(format!("winsol-token-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("engine.token");
        let _ = fs::remove_file(&p);
        let a = load_or_create(&p).unwrap();
        assert_eq!(a.len(), 64);
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(load_or_create(&p).unwrap(), a);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn compare() {
        assert!(equal("abc", "abc"));
        assert!(!equal("abc", "abd"));
        assert!(!equal("abc", "abcd"));
    }
}
