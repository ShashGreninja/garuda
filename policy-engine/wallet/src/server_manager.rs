//! Read-only zkAPI component discovery. Process management is a later phase.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const PROOF_FILES: [&str; 5] = [
    "request.pk",
    "request.vk",
    "withdrawal.pk",
    "withdrawal.vk",
    "manifest.json",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentStatus {
    pub client: Option<PathBuf>,
    pub walletd: Option<PathBuf>,
    pub proof_setup: bool,
}

impl ComponentStatus {
    pub fn display(&self) -> String {
        let client = if self.client.is_some() {
            "found"
        } else {
            "missing"
        };
        let walletd = if self.walletd.is_some() {
            "found"
        } else {
            "missing"
        };
        let proofs = if self.proof_setup { "found" } else { "missing" };
        format!("client {client} · walletd {walletd} · proofs {proofs}")
    }

    pub fn complete(&self) -> bool {
        self.client.is_some() && self.walletd.is_some() && self.proof_setup
    }
}

/// Locate the executables in PATH or the standard per-user install location.
/// This does not launch binaries or start services.
pub fn component_status() -> ComponentStatus {
    let home = env::var_os("HOME").map(PathBuf::from);
    component_status_in(env::var_os("PATH").as_deref(), home.as_deref())
}

fn component_status_in(path: Option<&std::ffi::OsStr>, home: Option<&Path>) -> ComponentStatus {
    let mut search = Vec::new();
    if let Some(path) = path {
        search.extend(env::split_paths(path));
    }
    if let Some(home) = home {
        search.push(home.join(".local/bin"));
    }
    let client = find_executable("zkapi-clientd", &search);
    let walletd = find_executable("zkapi-walletd", &search);
    let proof_setup = walletd.as_deref().is_some_and(proof_assets_present);
    ComponentStatus {
        client,
        walletd,
        proof_setup,
    }
}

fn find_executable(name: &str, search: &[PathBuf]) -> Option<PathBuf> {
    search.iter().map(|dir| dir.join(name)).find(|candidate| {
        fs::metadata(candidate)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

fn proof_assets_present(walletd: &Path) -> bool {
    let Ok(binary) = fs::canonicalize(walletd) else {
        return false;
    };
    let Some(bundle) = binary.parent().and_then(Path::parent) else {
        return false;
    };
    let setup = bundle.join("share/zkapi-clientd/proof-setup");
    PROOF_FILES.iter().all(|name| {
        fs::metadata(setup.join(name)).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn executable(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"test fixture").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn reports_missing_installation_components() {
        let root = std::env::temp_dir().join(format!("zkapi-status-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let status = component_status_in(None, Some(&root));
        assert!(!status.complete());
        assert_eq!(
            status.display(),
            "client missing · walletd missing · proofs missing"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn recognizes_the_release_bundle_layout_and_requires_all_proof_assets() {
        let root = std::env::temp_dir().join(format!("zkapi-status-bundle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let bin = root.join("lib/zkapi-clientd/releases/test/bin");
        executable(&bin.join("zkapi-clientd"));
        executable(&bin.join("zkapi-walletd"));
        let proofs = root.join("lib/zkapi-clientd/releases/test/share/zkapi-clientd/proof-setup");
        fs::create_dir_all(&proofs).unwrap();
        for name in PROOF_FILES {
            fs::write(proofs.join(name), b"asset").unwrap();
        }
        let status = component_status_in(Some(bin.as_os_str()), None);
        assert!(status.complete(), "{}", status.display());
        assert!(
            status
                .display()
                .contains("client found · walletd found · proofs found")
        );
        fs::remove_file(proofs.join("withdrawal.vk")).unwrap();
        assert!(!component_status_in(Some(bin.as_os_str()), None).complete());
        let _ = fs::remove_dir_all(root);
    }
}
