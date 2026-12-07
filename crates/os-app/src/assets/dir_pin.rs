use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
use os_core::path_guard::create_workspace_file;
use os_core::path_guard::{assert_within_root, is_reparse_or_symlink, resolve_real_root};
use uuid::Uuid;

use crate::error::AppError;

pub(super) fn asset_io(err: impl std::fmt::Display) -> AppError {
    AppError::Runtime(format!("项目资产文件操作失败: {err}"))
}

// Anchor directory creation and publication to the checked parent. On Windows the
// open directory handles deny rename and reparse writes throughout the operation.
pub(crate) struct AssetDirectory {
    pub(crate) path: PathBuf,
    #[cfg(unix)]
    dir: File,
    #[cfg(windows)]
    _pins: Vec<File>,
}

#[cfg(windows)]
pub(crate) fn pin_asset_directory(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_TRAVERSE: u32 = 0x20;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_READ: u32 = 1;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let pin = File::options()
        // Attribute-only handles do not participate in Windows share-access checks.
        .access_mode(FILE_TRAVERSE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)?;
    let meta = pin.metadata()?;
    if !meta.is_dir() || is_reparse_or_symlink(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "资产目录不是普通目录",
        ));
    }
    Ok(pin)
}

#[cfg(windows)]
fn publish_in_same_directory(file: &File, filename: &str) -> io::Result<()> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};

    #[repr(C)]
    struct RenameInformation {
        replace_if_exists: u32,
        root_directory: *mut c_void,
        name_bytes: u32,
        name: [u16; 256],
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSetInformationFile(
            file: *mut c_void,
            io_status: *mut [usize; 2],
            info: *const RenameInformation,
            size: u32,
            class: i32,
        ) -> i32;
        fn RtlNtStatusToDosError(status: i32) -> u32;
    }

    // FileRenameInformation with a basename and NULL root renames this open file in
    // its own directory. It doesn't reopen the destination directory by absolute path.
    let mut info = RenameInformation {
        replace_if_exists: 1,
        root_directory: std::ptr::null_mut(),
        name_bytes: 0,
        name: [0; 256],
    };
    for (index, unit) in filename.encode_utf16().enumerate() {
        let slot = info
            .name
            .get_mut(index)
            .ok_or_else(|| io::Error::other("资产文件名过长"))?;
        *slot = unit;
        info.name_bytes += 2;
    }
    const FILE_RENAME_INFORMATION: i32 = 10;
    let mut io_status = [0usize; 2];
    // The handle is synchronous and opened with DELETE; the aligned buffers live through the call.
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut io_status,
            &info,
            u32::try_from(std::mem::size_of_val(&info)).unwrap_or(u32::MAX),
            FILE_RENAME_INFORMATION,
        )
    };
    if status < 0 {
        let dos_err = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(
            i32::try_from(dos_err).unwrap_or(i32::MAX),
        ));
    }
    Ok(())
}

#[cfg(unix)]
mod relative_dir {
    use std::{
        ffi::{CStr, CString, c_char, c_int},
        fs::File,
        io,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::MetadataExt,
        },
    };

    unsafe extern "C" {
        fn mkdirat(fd: c_int, path: *const c_char, mode: std::ffi::c_uint) -> c_int;
        fn openat(fd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
        fn renameat(fd: c_int, old: *const c_char, new_fd: c_int, new: *const c_char) -> c_int;
        fn unlinkat(fd: c_int, path: *const c_char, flags: c_int) -> c_int;
    }

    fn name(s: &str) -> io::Result<CString> {
        CString::new(s).map_err(io::Error::other)
    }

    fn open_dir_at(parent: &File, path: &CStr) -> io::Result<File> {
        // The trailing /. (or ..) requires a directory even if the entry is replaced.
        let fd = unsafe {
            openat(parent.as_raw_fd(), path.as_ptr(), 0 /* O_RDONLY */)
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        file.try_clone() // owned close-on-exec descriptor
    }

    pub(super) fn child(parent: &File, component: &str, create: bool) -> io::Result<File> {
        let entry = name(component)?;
        if create && unsafe { mkdirat(parent.as_raw_fd(), entry.as_ptr(), 0o777) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::AlreadyExists {
                return Err(err);
            }
        }
        let dir = open_dir_at(parent, &name(&format!("{component}/."))?)?;
        let actual_parent = open_dir_at(&dir, c"..")?.metadata()?;
        let expected = parent.metadata()?;
        if (actual_parent.dev(), actual_parent.ino()) != (expected.dev(), expected.ino()) {
            return Err(io::Error::other("asset directory changed parent"));
        }
        Ok(dir)
    }

    pub(super) fn rename(dir: &File, from: &str, to: &str) -> io::Result<()> {
        let (from, to) = (name(from)?, name(to)?);
        let fd = dir.as_raw_fd();
        if unsafe { renameat(fd, from.as_ptr(), fd, to.as_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn verify_staged_file(file: &File, path: &std::path::Path) -> io::Result<()> {
        let named = std::fs::symlink_metadata(path)?;
        let opened = file.metadata()?;
        if !named.is_file() || (named.dev(), named.ino()) != (opened.dev(), opened.ino()) {
            return Err(io::Error::other("staged asset file changed"));
        }
        Ok(())
    }

    pub(super) fn remove(dir: &File, entry: &str) -> io::Result<()> {
        let entry = name(entry)?;
        if unsafe { unlinkat(dir.as_raw_fd(), entry.as_ptr(), 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl AssetDirectory {
    pub(crate) fn open(root: &Path, collection: &str, subdir: &str) -> Result<Self, AppError> {
        let root = resolve_real_root(root)?;
        let path = root.join(collection).join(subdir);
        #[cfg(windows)]
        {
            let mut pins = Vec::new();
            for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
                if dir.starts_with(&root) && dir != root {
                    match fs::create_dir(dir) {
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        result => result.map_err(|err| {
                            asset_io(format!("创建目录 {}: {err}", dir.display()))
                        })?,
                    }
                }
                pins.push(
                    pin_asset_directory(dir)
                        .map_err(|err| asset_io(format!("{}: {err}", dir.display())))?,
                );
            }
            Ok(Self { path, _pins: pins })
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mut dir = File::open("/").map_err(asset_io)?;
            for entry in path
                .ancestors()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .skip(1)
            {
                let component = entry
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| asset_io("无效的目录名"))?;
                dir =
                    relative_dir::child(&dir, component, entry.starts_with(&root) && entry != root)
                        .map_err(asset_io)?;
                let named = fs::symlink_metadata(entry).map_err(asset_io)?;
                let opened = dir.metadata().map_err(asset_io)?;
                if !named.is_dir()
                    || is_reparse_or_symlink(&named)
                    || (named.dev(), named.ino()) != (opened.dev(), opened.ino())
                {
                    return Err(AppError::InvalidArgument("资产目录已变化".into()));
                }
            }
            Ok(Self { path, dir })
        }
    }

    fn verify(&self, root: &Path, rel: &str) -> Result<(), AppError> {
        let filename = Path::new(rel)
            .file_name()
            .ok_or_else(|| asset_io("无效的目标文件名"))?;
        let expected = self.path.join(filename);
        let target = assert_within_root(root, rel).map_err(asset_io)?;
        if target != expected || resolve_real_root(&self.path)? != self.path {
            return Err(AppError::Conflict("资产目录已变化".into()));
        }
        match fs::symlink_metadata(&expected) {
            Ok(meta) if is_reparse_or_symlink(&meta) || !meta.is_file() => {
                return Err(AppError::InvalidArgument("资产目标不是普通文件".into()));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(asset_io(err)),
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let named = fs::symlink_metadata(&self.path).map_err(asset_io)?;
            let pinned = self.dir.metadata().map_err(asset_io)?;
            if (named.dev(), named.ino()) != (pinned.dev(), pinned.ino()) {
                return Err(AppError::Conflict("资产目录已替换".into()));
            }
        }
        Ok(())
    }

    pub(super) fn publish(
        &self,
        root: &Path,
        rel: &str,
        content: impl FnOnce(&mut File) -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        self.verify(root, rel)?;
        let (parent, filename) = rel
            .rsplit_once('/')
            .ok_or_else(|| asset_io("无效的目标文件名"))?;
        let temp = format!(".apply-{}.tmp", Uuid::new_v4().simple());
        let temp_rel = format!("{parent}/{temp}");
        #[cfg(windows)]
        let mut file = {
            use std::os::windows::fs::OpenOptionsExt;
            const GENERIC_WRITE: u32 = 0x4000_0000;
            const DELETE: u32 = 0x0001_0000;
            File::options()
                .create_new(true)
                .access_mode(GENERIC_WRITE | DELETE)
                .share_mode(1)
                .custom_flags(0x0020_0000 /* FILE_FLAG_OPEN_REPARSE_POINT */)
                .open(self.path.join(&temp))
                .map_err(asset_io)?
        };
        #[cfg(unix)]
        let mut file = create_workspace_file(root, &temp_rel).map_err(asset_io)?;
        let result = (|| {
            self.verify(root, &temp_rel)?;
            #[cfg(unix)]
            relative_dir::verify_staged_file(&file, &self.path.join(&temp)).map_err(asset_io)?;
            content(&mut file)?;
            file.sync_all().map_err(asset_io)?;
            self.verify(root, &temp_rel)?;
            self.verify(root, rel)?;
            #[cfg(windows)]
            publish_in_same_directory(&file, filename)
                .map_err(|err| asset_io(format!("发布文件 {filename}: {err}")))?;
            #[cfg(unix)]
            {
                relative_dir::verify_staged_file(&file, &self.path.join(&temp))
                    .map_err(asset_io)?;
                relative_dir::rename(&self.dir, &temp, filename).map_err(asset_io)?;
            }
            self.verify(root, rel)
        })();
        if result.is_err() {
            self.discard_file(file, &temp);
        }
        result
    }

    pub(crate) fn discard_file(&self, file: File, name: &str) {
        #[cfg(windows)]
        {
            drop(file);
            let _ = fs::remove_file(self.path.join(name));
        }
        #[cfg(unix)]
        if relative_dir::verify_staged_file(&file, &self.path.join(name)).is_ok() {
            let _ = relative_dir::remove(&self.dir, name);
        }
    }
}
