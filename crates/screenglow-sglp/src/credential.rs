//! The pairing credential: a 256-bit bearer token in a user-only file.
//!
//! The token lives in a dedicated credential directory, separate from the exportable
//! configuration. On Unix the directory is 0700 and the file 0600, both owned by the user.
//! On Windows inherited permissions are not trusted: the directory receives a protected
//! access control list that grants access to the current user only, files created in it
//! inherit that entry, and the file's list is verified after every write and before every
//! read. The verification accepts only the current user, LocalSystem and the built-in
//! Administrators (who can take any file regardless), the rule Win32-OpenSSH applies to
//! private keys. Writes go through a unique temporary file and an atomic rename.
//!
//! The file format is unchanged (64 hex digits and a newline), so SGLP clients keep reading
//! it with `sglp_discovery::read_token_file`.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use sglp_core::Token;

/// What happened to a credential written by an older build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adoption {
    /// The legacy token now also lives in the credential directory.
    Adopted,
    /// A token already exists in the credential directory; nothing was changed.
    AlreadyPresent,
    /// There is no legacy token.
    NoLegacy,
    /// The legacy file was readable by other users, so it is not trusted; a new token will be
    /// issued when one is needed.
    NotPrivate,
}

/// Reads the credential, creating it on first use.
pub(crate) fn load_or_create(path: &Path) -> io::Result<Token> {
    match read(path) {
        Ok(token) => Ok(token),
        Err(error) if error.kind() == io::ErrorKind::NotFound => create(path),
        Err(error) => Err(error),
    }
}

/// Reads an existing credential after checking that only the user can access it.
fn read(path: &Path) -> io::Result<Token> {
    #[cfg(windows)]
    if fs::symlink_metadata(path).is_ok() {
        protect_file(path)?;
    }
    sglp_discovery::read_token_file(path)
}

/// Generates a new 256-bit credential and stores it with user-only permissions.
pub(crate) fn create(path: &Path) -> io::Result<Token> {
    let token = sglp_server::generate_token()?;
    store(path, &token)?;
    Ok(token)
}

/// Copies the token of an older build into `path`, unless `path` already holds one.
///
/// The legacy file is left in place, so clients configured with its path keep working until
/// the token is rotated.
pub fn adopt_legacy(legacy: &Path, path: &Path) -> io::Result<Adoption> {
    if fs::symlink_metadata(path).is_ok() {
        return Ok(Adoption::AlreadyPresent);
    }
    let token = match sglp_discovery::read_token_file(legacy) {
        Ok(token) => token,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Adoption::NoLegacy),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(Adoption::NotPrivate),
        Err(error) => return Err(error),
    };
    store(path, &token)?;
    Ok(Adoption::Adopted)
}

fn store(path: &Path, token: &Token) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "credential path has no directory"))?;
    private_directory(directory)?;
    // tempfile creates the file with mode 0600 on Unix; on Windows it inherits the
    // directory's user-only entry.
    let mut temporary = tempfile::Builder::new()
        .prefix(".sglp-token.")
        .tempfile_in(directory)?;
    temporary.write_all(token.expose_secret().as_bytes())?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    #[cfg(windows)]
    protect_file(path)?;
    Ok(())
}

/// Creates the credential directory or makes an existing one private to the user.
fn private_directory(directory: &Path) -> io::Result<()> {
    screenglow_core::config::create_private_dir(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.is_dir() || metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the credential directory must be a directory owned by the user",
            ));
        }
        if metadata.mode() & 0o077 != 0 {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(windows)]
    if !acl::is_private(directory)? {
        acl::restrict(directory, acl::Scope::DirectoryAndChildren)?;
    }
    Ok(())
}

/// Ensures only the current user can access the credential file on Windows.
#[cfg(windows)]
fn protect_file(path: &Path) -> io::Result<()> {
    if !acl::is_private(path)? {
        acl::restrict(path, acl::Scope::Object)?;
        if !acl::is_private(path)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the pairing token could not be restricted to the current user; this file system or \
                 environment (for example Wine) does not apply Windows access control lists",
            ));
        }
    }
    Ok(())
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "Win32 access control list calls")]
mod acl {
    //! User-only discretionary access control lists through the Win32 security API.

    use std::ffi::c_void;
    use std::io;
    use std::path::Path;
    use std::ptr;

    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree, WIN32_ERROR};
    use windows::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS,
        SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, CreateWellKnownSid,
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation, GetTokenInformation, NO_INHERITANCE,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_MAX_SID_SIZE,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_QUERY, TOKEN_USER, TokenUser, WELL_KNOWN_SID_TYPE,
        WinBuiltinAdministratorsSid, WinLocalSystemSid,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{HSTRING, PWSTR};

    /// `FILE_ALL_ACCESS`: every standard and file-specific right.
    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    /// `ACCESS_ALLOWED_ACE_TYPE`.
    const ACCESS_ALLOWED: u8 = 0;
    /// `ACCESS_DENIED_ACE_TYPE`; denials never widen access.
    const ACCESS_DENIED: u8 = 1;

    /// Whether the entry applies to the object only or is inherited by its children.
    #[derive(Debug, Clone, Copy)]
    pub(super) enum Scope {
        Object,
        DirectoryAndChildren,
    }

    fn check(status: WIN32_ERROR) -> io::Result<()> {
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(status.0.cast_signed()))
        }
    }

    /// Frees a buffer the security API allocated with `LocalAlloc`.
    struct Local(*mut c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the pointer came from a security API that documents LocalFree as
                // its release function, and it is freed exactly once.
                let _ = unsafe { LocalFree(Some(HLOCAL(self.0))) };
            }
        }
    }

    /// The `TOKEN_USER` of this process, kept in an aligned buffer that owns the SID.
    struct CurrentUser(Vec<u64>);

    impl CurrentUser {
        fn query() -> io::Result<Self> {
            let mut token = HANDLE::default();
            // SAFETY: the pseudo-handle of the current process is always valid and `token`
            // is a valid out pointer.
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) }
                .map_err(io::Error::other)?;
            let mut length = 0_u32;
            // SAFETY: a size query with no buffer; the expected failure reports the size.
            let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &raw mut length) };
            let mut buffer = vec![0_u64; (length as usize).div_ceil(8).max(1)];
            // SAFETY: the buffer holds at least `length` bytes with 8-byte alignment.
            let result = unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    Some(buffer.as_mut_ptr().cast()),
                    length,
                    &raw mut length,
                )
            };
            // SAFETY: the token handle was opened above and is closed once.
            let _ = unsafe { CloseHandle(token) };
            result.map_err(io::Error::other)?;
            Ok(Self(buffer))
        }

        fn sid(&self) -> PSID {
            // SAFETY: GetTokenInformation filled the buffer with a TOKEN_USER whose SID
            // points inside the same buffer, which lives as long as `self`.
            unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }
    }

    /// A well-known SID in an aligned buffer.
    struct WellKnown(Vec<u64>);

    impl WellKnown {
        fn create(kind: WELL_KNOWN_SID_TYPE) -> io::Result<Self> {
            let mut buffer = vec![0_u64; (SECURITY_MAX_SID_SIZE as usize).div_ceil(8)];
            let mut size = SECURITY_MAX_SID_SIZE;
            // SAFETY: the buffer holds SECURITY_MAX_SID_SIZE bytes, enough for any SID.
            unsafe { CreateWellKnownSid(kind, None, Some(PSID(buffer.as_mut_ptr().cast())), &raw mut size) }
                .map_err(io::Error::other)?;
            Ok(Self(buffer))
        }

        fn sid(&self) -> PSID {
            PSID(self.0.as_ptr().cast_mut().cast())
        }
    }

    /// Replaces the object's list with one protected entry granting the current user full
    /// control; inherited entries from the parent no longer apply.
    pub(super) fn restrict(path: &Path, scope: Scope) -> io::Result<()> {
        let user = CurrentUser::query()?;
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_ALL_ACCESS,
            grfAccessMode: SET_ACCESS,
            grfInheritance: match scope {
                Scope::Object => NO_INHERITANCE,
                Scope::DirectoryAndChildren => SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            },
            Trustee: TRUSTEE_W {
                pMultipleTrustee: ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: PWSTR(user.sid().0.cast()),
            },
        };
        let mut acl: *mut ACL = ptr::null_mut();
        // SAFETY: one fully initialized entry whose SID outlives the call; `acl` receives a
        // LocalAlloc buffer released by the guard below.
        check(unsafe { SetEntriesInAclW(Some(&[access]), None, &raw mut acl) })?;
        let _acl = Local(acl.cast());
        let name = HSTRING::from(path.as_os_str());
        // SAFETY: `name` is a valid wide path and `acl` a valid list for the whole call.
        check(unsafe {
            SetNamedSecurityInfoW(
                &name,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            )
        })
    }

    /// Whether every allowing entry of the object's list belongs to the current user,
    /// LocalSystem or the built-in Administrators.
    pub(super) fn is_private(path: &Path) -> io::Result<bool> {
        let user = CurrentUser::query()?;
        let trusted = [
            WellKnown::create(WinLocalSystemSid)?,
            WellKnown::create(WinBuiltinAdministratorsSid)?,
        ];
        let name = HSTRING::from(path.as_os_str());
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid wide path and out pointers; the descriptor is freed by the guard.
        check(unsafe {
            GetNamedSecurityInfoW(
                &name,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&raw mut dacl),
                None,
                &raw mut descriptor,
            )
        })?;
        let _descriptor = Local(descriptor.0);
        if dacl.is_null() {
            // A missing list grants everyone full access.
            return Ok(false);
        }
        let mut size = ACL_SIZE_INFORMATION::default();
        // SAFETY: `dacl` points into the live descriptor; `size` is a correctly sized buffer.
        unsafe {
            GetAclInformation(
                dacl,
                (&raw mut size).cast(),
                u32::try_from(size_of::<ACL_SIZE_INFORMATION>()).unwrap_or(u32::MAX),
                AclSizeInformation,
            )
        }
        .map_err(io::Error::other)?;
        for index in 0..size.AceCount {
            let mut entry: *mut c_void = ptr::null_mut();
            // SAFETY: `index` is below the reported entry count of the live list.
            unsafe { GetAce(dacl, index, &raw mut entry) }.map_err(io::Error::other)?;
            // SAFETY: every entry starts with an ACE_HEADER.
            let kind = unsafe { (*entry.cast::<ACE_HEADER>()).AceType };
            match kind {
                ACCESS_DENIED => {}
                ACCESS_ALLOWED => {
                    let allowed = entry.cast::<ACCESS_ALLOWED_ACE>();
                    // SAFETY: an ACCESS_ALLOWED_ACE stores its SID starting at SidStart.
                    let sid = PSID(unsafe { (&raw mut (*allowed).SidStart).cast() });
                    // SAFETY: all SIDs are valid for the duration of the comparisons.
                    let allowed_principal = unsafe { EqualSid(sid, user.sid()) }.is_ok()
                        || trusted
                            .iter()
                            .any(|known| unsafe { EqualSid(sid, known.sid()) }.is_ok());
                    if !allowed_principal {
                        return Ok(false);
                    }
                }
                // Object and callback entries are not expected here; treat them as foreign.
                _ => return Ok(false),
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(name: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("screenglow-credential-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        directory
    }

    #[test]
    fn the_credential_is_private_reused_and_rotated() {
        let root = directory("rotate");
        let path = root.join("credentials").join("sglp-token");
        let first = load_or_create(&path).expect("created");
        let again = load_or_create(&path).expect("read back");
        assert_eq!(first.expose_secret(), again.expose_secret());
        assert_eq!(first.expose_secret().len(), 64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().expect("directory")), 0o700);
        }
        #[cfg(windows)]
        {
            assert!(acl::is_private(&path).expect("file list"));
            assert!(acl::is_private(path.parent().expect("directory")).expect("directory list"));
        }
        let rotated = create(&path).expect("rotated");
        assert_ne!(rotated.expose_secret(), first.expose_secret());
        assert_eq!(
            sglp_discovery::read_token_file(&path)
                .expect("clients read the same format")
                .expose_secret(),
            rotated.expose_secret()
        );
        assert!(!format!("{rotated:?}").contains(rotated.expose_secret()));
        let leftovers = fs::read_dir(path.parent().expect("directory"))
            .expect("list")
            .count();
        assert_eq!(leftovers, 1, "no temporary file remains");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_shared_credential_directory_is_made_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = directory("shared-dir");
        let credentials = root.join("credentials");
        fs::create_dir_all(&credentials).expect("mkdir");
        fs::set_permissions(&credentials, fs::Permissions::from_mode(0o775)).expect("chmod");
        load_or_create(&credentials.join("sglp-token")).expect("created");
        let mode = fs::metadata(&credentials).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_legacy_token_is_adopted_once_and_left_in_place() {
        let root = directory("adopt");
        let legacy = root.join("screenglow-rs").join("sglp-token");
        let path = root.join("credentials").join("sglp-token");
        assert_eq!(
            adopt_legacy(&legacy, &path).expect("no legacy"),
            Adoption::NoLegacy
        );
        let original = create(&legacy).expect("legacy token");
        assert_eq!(adopt_legacy(&legacy, &path).expect("adopted"), Adoption::Adopted);
        assert_eq!(
            load_or_create(&path).expect("read").expose_secret(),
            original.expose_secret()
        );
        assert_eq!(
            sglp_discovery::read_token_file(&legacy)
                .expect("legacy kept")
                .expose_secret(),
            original.expose_secret()
        );
        let rotated = create(&path).expect("rotated");
        assert_eq!(
            adopt_legacy(&legacy, &path).expect("present"),
            Adoption::AlreadyPresent
        );
        assert_eq!(
            load_or_create(&path).expect("read").expose_secret(),
            rotated.expose_secret()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_readable_legacy_token_is_not_trusted() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = directory("readable");
        let legacy = root.join("legacy").join("sglp-token");
        create(&legacy).expect("legacy token");
        fs::set_permissions(&legacy, fs::Permissions::from_mode(0o644)).expect("chmod");
        let path = root.join("credentials").join("sglp-token");
        assert_eq!(
            adopt_legacy(&legacy, &path).expect("checked"),
            Adoption::NotPrivate
        );
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&root);
    }
}
