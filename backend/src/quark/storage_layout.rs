//! Keep workspaces outside configured output roots and ownership evidence in directory xattrs.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    os::fd::AsRawFd,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
};

const ATTRIBUTE: &[u8] = b"user.quark-group-owner\0";
unsafe fn get_attribute(fd: libc::c_int, buffer: *mut libc::c_void, length: usize) -> isize {
    #[cfg(target_os = "macos")]
    {
        libc::fgetxattr(fd, ATTRIBUTE.as_ptr().cast(), buffer, length, 0, 0)
    }
    #[cfg(not(target_os = "macos"))]
    {
        libc::fgetxattr(fd, ATTRIBUTE.as_ptr().cast(), buffer, length)
    }
}
pub(super) fn configured_base(root: &Path) -> Result<Option<PathBuf>> {
    let Some(base) = std::env::var_os("QUARK_WORK_ROOT") else {
        return Ok(None);
    };
    let allowed = std::env::var_os("QUARK_DOWNLOAD_LOCATIONS_ROOT")
        .map(PathBuf::from)
        .ok_or_else(|| {
            Error::Invalid("QUARK_WORK_ROOT requires QUARK_DOWNLOAD_LOCATIONS_ROOT".into())
        })?;
    // Legacy private account roots are retained as-is; externally selected output
    // paths all use the configured workspace root, on the same mounted filesystem.
    let root = if root.try_exists()? {
        root.canonicalize()?
    } else {
        root.to_path_buf()
    };
    if root.starts_with(allowed.canonicalize()?) {
        Ok(Some(base.into()))
    } else {
        Ok(None)
    }
}
pub(super) fn workspace(root: &Path, base: Option<&Path>) -> Result<(PathBuf, File, bool)> {
    let legacy = root.join(".quark-work");
    let Some(base) = base else {
        private_dir(&legacy)?;
        let lock = workspace_lock(&legacy.join("service.lock"))?;
        return Ok((legacy, lock, false));
    };
    if !base.is_absolute() {
        return Err(Error::Invalid("workspace root must be absolute".into()));
    }
    private_dir(base)?;
    let base = base.canonicalize()?;
    if root.starts_with(&base)
        || base.starts_with(root)
        || fs::metadata(root)?.dev() != fs::metadata(&base)?.dev()
    {
        return Err(Error::Invalid(
            "workspace must be separate from outputs on the same filesystem".into(),
        ));
    }
    let work = base.join(hex::encode(Sha256::digest(root.as_os_str().as_bytes())));
    let legacy_exists = match fs::symlink_metadata(&legacy) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    if legacy_exists {
        if !fs::symlink_metadata(&legacy)?.is_dir() {
            return Err(Error::Conflict(
                "legacy workspace is not a directory".into(),
            ));
        }
        let lock = workspace_lock(&legacy.join("service.lock"))?;
        if work.try_exists()? {
            return Err(Error::Conflict(
                "both legacy and external workspaces exist; left untouched".into(),
            ));
        }
        // Rename preserves all checkpoints, receipts, hardlinks and the held lock inode.
        fs::rename(&legacy, &work).map_err(|error| {
            if error.raw_os_error() == Some(libc::EXDEV) {
                Error::Invalid("workspace and outputs must share one bind mount".into())
            } else {
                error.into()
            }
        })?;
        sync_dir(root)?;
        sync_dir(&base)?;
        Ok((work, lock, true))
    } else {
        private_dir(&work)?;
        let lock = workspace_lock(&work.join("service.lock"))?;
        Ok((work, lock, true))
    }
}
fn directory(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?)
}
fn attribute(file: &File) -> Result<Option<Vec<u8>>> {
    let size = unsafe { get_attribute(file.as_raw_fd(), std::ptr::null_mut(), 0) };
    if size < 0 {
        let error = std::io::Error::last_os_error();
        let missing = error.raw_os_error() == Some(libc::ENODATA);
        #[cfg(target_os = "macos")]
        let missing = missing || error.raw_os_error() == Some(libc::ENOATTR);
        if missing {
            return Ok(None);
        }
        return Err(Error::Invalid(
            "output filesystem must support user xattrs for clean directories".into(),
        ));
    }
    if size > 1024 {
        return Err(Error::Integrity(
            "invalid output directory ownership attribute".into(),
        ));
    }
    let mut bytes = vec![0; size as usize];
    let read = unsafe { get_attribute(file.as_raw_fd(), bytes.as_mut_ptr().cast(), bytes.len()) };
    if read != size {
        return Err(Error::Integrity(
            "output ownership attribute changed".into(),
        ));
    }
    Ok(Some(bytes))
}
fn set_attribute(file: &File, bytes: &[u8]) -> Result<()> {
    let result = unsafe {
        #[cfg(target_os = "macos")]
        {
            libc::fsetxattr(
                file.as_raw_fd(),
                ATTRIBUTE.as_ptr().cast(),
                bytes.as_ptr().cast(),
                bytes.len(),
                0,
                libc::XATTR_CREATE,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            libc::fsetxattr(
                file.as_raw_fd(),
                ATTRIBUTE.as_ptr().cast(),
                bytes.as_ptr().cast(),
                bytes.len(),
                libc::XATTR_CREATE,
            )
        }
    };
    if result != 0 {
        return Err(Error::Invalid(
            "could not create directory ownership attribute".into(),
        ));
    }
    file.sync_all()?;
    if attribute(file)?.as_deref() != Some(bytes) {
        return Err(Error::Integrity(
            "directory ownership attribute was not preserved".into(),
        ));
    }
    Ok(())
}
impl Store {
    pub(super) fn create_group_owner(&self, proof: &Path, output: &Path) -> Result<()> {
        if self.external_work {
            set_attribute(&directory(output)?, &read_private(proof)?)
        } else {
            fs::hard_link(proof, output.join(".quark-group-owner"))?;
            Ok(())
        }
    }
    pub(super) fn check_group_owner(
        &self,
        proof: &Path,
        output: &Path,
        plan_id: &str,
        fingerprint: &str,
    ) -> Result<()> {
        verify_owner(proof, plan_id, fingerprint)?;
        let directory = directory(output)?;
        let marker = output.join(".quark-group-owner");
        if !self.external_work {
            if !same_file(proof, &marker)? {
                return Err(Error::Conflict("group output ownership mismatch".into()));
            }
            return Ok(());
        }
        let expected = read_private(proof)?;
        match attribute(&directory)? {
            Some(value) if value == expected => {}
            None if regular(&marker)? && same_file(proof, &marker)? => {
                set_attribute(&directory, &expected)?
            }
            _ => return Err(Error::Conflict("group output ownership mismatch".into())),
        }
        if regular(&marker)? {
            if !same_file(proof, &marker)? {
                return Err(Error::Conflict(
                    "legacy group ownership file is not registered".into(),
                ));
            }
            // Only remove a verified legacy hardlink after the replacement is durable.
            fs::remove_file(&marker)?;
            directory.sync_all()?;
        }
        Ok(())
    }
}
