use std::ffi::{OsStr, OsString, c_void};
use std::fs::{self, File, Metadata};
use std::io;
use std::mem::MaybeUninit;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::task::{Context, Poll};

use anyhow::{Context as _, Result, ensure};
use async_process::Command;
use async_process::windows::CommandExt as _;
use smol::Async;
use smol::io::{AsyncRead, AsyncWrite};
use uds_windows::UnixStream;
use windows_sys::Win32::Foundation::{LocalFree, S_OK};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo, NO_MULTIPLE_TRUSTEE,
    SDDL_REVISION_1, SE_FILE_OBJECT, SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID,
    TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, GetTokenInformation, OBJECT_INHERIT_ACE,
    SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_SHARE_READ,
    FILE_SHARE_WRITE, GetShortPathNameW, GetVolumeInformationByHandleW, READ_CONTROL, WRITE_DAC,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentProcess, OpenProcessToken,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath};

use super::{Artifact, SOCKET_NAME};

pub(super) const BUNDLE: &str = "OpenCode Browser Engine";
const BOOTSTRAP: &str = "opencode-browser-engine.exe";
const SOCKET_PATH_MAX: usize = 107;
const SOCKET_PREFIX: &str = "shob-";
const SOCKET_RANDOM_LEN: usize = 12;

#[cfg(target_arch = "x86_64")]
pub(super) const ARTIFACT: Artifact = Artifact {
    sha: "e1a909740348f7a86c1da8a450ab9288d0edcc4e11b3a8db40bcebb1355b8cf3",
    size: 144_549_321,
    filename: "OpenCode-Browser-Engine-156.0.26.40-windows-x64.tar.zst",
};
#[cfg(target_arch = "aarch64")]
pub(super) const ARTIFACT: Artifact = Artifact {
    sha: "c71e108da9d2ff333d65c7d8f0604ffb20cbadb4d4178e1634b3819c559d3262",
    size: 133_690_847,
    filename: "OpenCode-Browser-Engine-156.0.26.40-windows-arm64.tar.zst",
};

#[derive(Clone)]
pub(super) struct Socket(Arc<Async<UnixStream>>);

impl AsyncRead for Socket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0.as_ref()).poll_read(cx, bytes)
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0.as_ref()).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0.as_ref()).poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0.as_ref()).poll_close(cx)
    }
}

pub(super) async fn connect(path: &Path) -> Result<Socket> {
    let path = path.to_path_buf();
    let stream = smol::unblock(move || UnixStream::connect(path))
        .await
        .context("connecting to the Windows browser socket")?;
    Ok(Socket(Arc::new(Async::new(stream)?)))
}

pub(super) fn command(bundle: &Path, profile: &Path, socket: &Path) -> Command {
    let mut cmd = Command::new(bundle.join(BOOTSTRAP));
    // This signed CEF launcher initializes the sandbox before loading the engine DLL.
    cmd.creation_flags(CREATE_NO_WINDOW)
        .current_dir(bundle)
        .arg("--socket")
        .arg(socket)
        .args(["--cpu-frames", "--lang", "en-US"])
        .env("OPENCODE_BROWSER_PROFILE", profile)
        .env("OPENCODE_RUNE_OTEL", "0");
    cmd
}

pub(super) fn check_bundle(bundle: &Path) -> Result<()> {
    check_metadata(bundle, &fs::symlink_metadata(bundle)?, true)?;
    let locales = bundle.join("locales");
    check_metadata(&locales, &fs::symlink_metadata(&locales)?, true)?;
    for name in [
        BOOTSTRAP,
        "opencode-browser-engine.dll",
        "chrome_elf.dll",
        "libcef.dll",
        "dxcompiler.dll",
        "icudtl.dat",
        "resources.pak",
        "locales/en-US.pak",
    ] {
        let path = bundle.join(name);
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("missing Windows browser engine file {}", path.display()))?;
        check_metadata(&path, &metadata, false)?;
    }
    Ok(())
}

pub(super) fn prepare_bundle(bundle: &Path) -> Result<()> {
    check_bundle(bundle)?;
    // Only the verified, freshly extracted bundle is in scope for inherited AppContainer RX.
    let dir = open_dir(bundle, READ_CONTROL | WRITE_DAC)?;
    require_acls(&dir)?;
    grant_sandbox_rx(&dir).context("granting Chromium sandbox access to the engine bundle")
}

fn check_metadata(path: &Path, metadata: &Metadata, directory: bool) -> Result<()> {
    let right_kind = if directory {
        metadata.is_dir()
    } else {
        metadata.is_file()
    };
    ensure!(
        right_kind && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "unexpected Windows browser engine path: {}",
        path.display()
    );
    Ok(())
}

fn open_dir(path: &Path, access: u32) -> Result<File> {
    let dir = File::options()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .with_context(|| format!("opening Windows browser directory {}", path.display()))?;
    check_metadata(path, &dir.metadata()?, true)?;
    Ok(dir)
}

fn require_acls(dir: &File) -> Result<()> {
    const FILE_PERSISTENT_ACLS: u32 = 0x8;
    let mut flags = 0;
    // SAFETY: The open directory handle and flags out-pointer live through the call.
    win_bool(unsafe {
        GetVolumeInformationByHandleW(
            dir.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    })?;
    ensure!(
        flags & FILE_PERSISTENT_ACLS != 0,
        "Windows browser engine requires a volume with persistent access control lists"
    );
    Ok(())
}

fn grant_sandbox_rx(dir: &File) -> Result<()> {
    let packages = sid("S-1-15-2-1")?;
    let restricted_packages = sid("S-1-15-2-2")?;
    let entries = [&packages, &restricted_packages].map(|sid| EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: sid.0.cast(),
        },
    });
    let mut old_acl = null_mut();
    let mut descriptor = null_mut();
    let handle = dir.as_raw_handle();
    // SAFETY: The directory handle and out-pointers are valid. The descriptor owns old_acl.
    win_status(unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old_acl,
            null_mut(),
            &mut descriptor,
        )
    })?;
    let _descriptor = LocalAllocation(descriptor);
    ensure!(
        !old_acl.is_null(),
        "Windows browser engine bundle has no DACL"
    );
    let mut new_acl = null_mut();
    // SAFETY: The entries and their SIDs, the old descriptor, and the out-pointer are live.
    win_status(unsafe {
        SetEntriesInAclW(
            entries.len() as u32,
            entries.as_ptr(),
            old_acl,
            &mut new_acl,
        )
    })?;
    let _new_acl = LocalAllocation(new_acl.cast());
    // SAFETY: The new ACL and the directory opened with WRITE_DAC remain valid.
    win_status(unsafe {
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new_acl,
            null(),
        )
    })?;
    Ok(())
}

pub(super) struct SocketDir(PathBuf);

impl SocketDir {
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn socket_dir() -> Result<SocketDir> {
    let base = socket_base()?;
    let parent = open_dir(&base, READ_CONTROL)?;
    require_acls(&parent)?;
    let user = current_user_sid()?;
    let sddl = wide(OsStr::new(&format!(
        "O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)"
    )));
    let mut descriptor = null_mut();
    // SAFETY: The NUL-terminated string and output pointer are valid during the call.
    win_bool(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    })?;
    let descriptor = LocalAllocation(descriptor);
    let attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    let temp = tempfile::Builder::new()
        .prefix(SOCKET_PREFIX)
        .rand_bytes(SOCKET_RANDOM_LEN)
        .disable_cleanup(true)
        .make_in(&base, |path| {
            let path_wide = wide(path.as_os_str());
            // SAFETY: The pathname is NUL-terminated, and attrs owns a live descriptor reference.
            win_bool(unsafe { CreateDirectoryW(path_wide.as_ptr(), &attrs) })?;
            Ok(SocketDir(path.to_owned()))
        })
        .context("creating the private Windows browser socket directory")?;
    Ok(temp.into_parts().0)
}

fn socket_base() -> Result<PathBuf> {
    if let Some(dirs) = directories::BaseDirs::new() {
        let base = dirs.data_local_dir();
        if path_fits(base) {
            return Ok(base.to_owned());
        }
        if let Some(short) = short_path(base).filter(|path| path_fits(path)) {
            return Ok(short);
        }
    }
    let base = program_data()?;
    ensure!(
        path_fits(&base),
        "Windows browser socket path exceeds 107 UTF-8 bytes"
    );
    Ok(base)
}

fn path_fits(base: &Path) -> bool {
    base.to_str().is_some_and(|base| {
        base.len() + 2 + SOCKET_PREFIX.len() + SOCKET_RANDOM_LEN + SOCKET_NAME.len()
            <= SOCKET_PATH_MAX
    })
}

fn short_path(path: &Path) -> Option<PathBuf> {
    let path = wide(path.as_os_str());
    let mut short = [0; SOCKET_PATH_MAX + 1];
    // SAFETY: The input is NUL-terminated, and the writable buffer matches the supplied length.
    let len = unsafe { GetShortPathNameW(path.as_ptr(), short.as_mut_ptr(), short.len() as u32) };
    let len = len as usize;
    (0 < len && len < short.len()).then(|| OsString::from_wide(&short[..len]).into())
}

fn program_data() -> Result<PathBuf> {
    let mut path = null_mut();
    // SAFETY: Both the well-known folder ID and out-pointer are valid.
    let status = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, null_mut(), &mut path) };
    if status != S_OK {
        // SAFETY: The shell owns the allocation contract even on failure; null is allowed.
        unsafe { CoTaskMemFree(path.cast()) };
        anyhow::bail!("locating Windows ProgramData (HRESULT {status:#x})");
    }
    // SAFETY: Success yields a NUL-terminated string allocated by the shell; free it after copying.
    let value = unsafe {
        let value = OsString::from_wide(wide_slice(path));
        CoTaskMemFree(path.cast());
        value
    };
    Ok(value.into())
}

fn sid(value: &str) -> io::Result<LocalAllocation> {
    let value = wide(OsStr::new(value));
    let mut sid = null_mut();
    // SAFETY: The input is NUL-terminated, and the out-pointer is valid.
    win_bool(unsafe { ConvertStringSidToSidW(value.as_ptr(), &mut sid) })?;
    Ok(LocalAllocation(sid))
}

fn current_user_sid() -> Result<String> {
    #[repr(C)]
    struct User {
        token: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut token = null_mut();
    // SAFETY: The out-pointer is valid, and on success the handle is owned by this process.
    win_bool(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    // SAFETY: OpenProcessToken returned a newly owned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut user = MaybeUninit::<User>::uninit();
    let mut written = 0;
    // SAFETY: The aligned buffer holds TOKEN_USER and the largest possible SID.
    win_bool(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            size_of::<User>() as u32,
            &mut written,
        )
    })?;
    let mut text = null_mut();
    // SAFETY: GetTokenInformation initialized TOKEN_USER and its SID within user.
    win_bool(unsafe { ConvertSidToStringSidW((*user.as_ptr()).token.User.Sid, &mut text) })?;
    let text = LocalAllocation(text.cast());
    // SAFETY: The owned buffer from ConvertSidToStringSidW is NUL-terminated.
    Ok(String::from_utf16(unsafe { wide_slice(text.0.cast()) })?)
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

// The caller owns the NUL-terminated buffer for the returned slice's lifetime.
unsafe fn wide_slice<'a>(ptr: *const u16) -> &'a [u16] {
    let mut len = 0;
    // SAFETY: The OS string's terminator is part of its allocation.
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        std::slice::from_raw_parts(ptr, len)
    }
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: The pointer was allocated by a Windows API that requires LocalFree.
        unsafe { LocalFree(self.0) };
    }
}

fn win_bool(value: i32) -> io::Result<()> {
    if value == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn win_status(status: u32) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smol::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use std::io::{Read as _, Write as _};

    #[test]
    fn browser_ipc_round_trips_in_the_private_socket_directory() -> Result<()> {
        let directory = socket_dir()?;
        let path = directory.path().join(SOCKET_NAME);
        let listener = uds_windows::UnixListener::bind(&path)?;
        smol::block_on(async {
            let mut writer = connect(&path).await?;
            let mut reader = writer.clone();
            let (mut peer, _) = listener.accept()?;
            peer.write_all(b"ready")?;
            let mut ready = [0; 5];
            reader.read_exact(&mut ready).await?;
            assert_eq!(&ready, b"ready");
            writer.write_all(b"shutdown").await?;
            let mut shutdown = [0; 8];
            peer.read_exact(&mut shutdown)?;
            assert_eq!(&shutdown, b"shutdown");
            Ok(())
        })
    }
}
