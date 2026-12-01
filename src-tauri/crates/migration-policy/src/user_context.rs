//! Read-only current-user evidence for a future migration gate.
//!
//! No directory is created or trusted merely because it is returned here.
//! The caller must still validate ownership, ACLs, reparse points, and volume
//! behavior. Thread impersonation is intentionally rejected until it has a
//! separately verified contract. The process token identifies the account
//! running this process; it does not prove that this is the intended interactive
//! user, particularly for services or elevation under another account.

use std::path::PathBuf;

pub struct UserContext {
    user_binding: [u8; 32],
    local_app_data: PathBuf,
}

impl UserContext {
    pub fn user_binding(&self) -> [u8; 32] {
        self.user_binding
    }

    pub fn local_app_data(&self) -> &std::path::Path {
        &self.local_app_data
    }

    #[cfg(test)]
    pub(crate) fn for_test(binding: [u8; 32]) -> Self {
        Self {
            user_binding: binding,
            local_app_data: PathBuf::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextError {
    ImpersonationUnsupported,
    TokenUnavailable,
    InvalidSid,
    KnownFolderUnavailable,
    InteractiveUserUnavailable,
    InteractiveUserMismatch,
    ProcessUserMismatch,
}

/// Aligned, private SID buffer. It deliberately has no Debug implementation.
#[cfg(windows)]
pub(crate) struct UserSid {
    words: Vec<u32>,
    length: usize,
}

#[cfg(windows)]
impl UserSid {
    pub(crate) fn as_psid(&self) -> windows::Win32::Security::PSID {
        windows::Win32::Security::PSID(self.words.as_ptr().cast_mut().cast())
    }
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast(), self.length) }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::{ContextError, UserContext, UserSid};
    use sha2::{Digest, Sha256};
    use std::{mem, path::PathBuf, slice};
    use windows::{
        core::{HRESULT, PCWSTR, PWSTR},
        Win32::{
            Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_TOKEN, HANDLE},
            Security::{
                GetLengthSid, GetTokenInformation, IsValidSid, LookupAccountNameW, SidTypeUser,
                TokenSessionId, TokenUser, PSID, SID_NAME_USE, TOKEN_IMPERSONATE, TOKEN_QUERY,
                TOKEN_USER,
            },
            System::{
                Com::CoTaskMemFree,
                RemoteDesktop::{
                    WTSDomainName, WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName,
                    WTS_INFO_CLASS,
                },
                Threading::{
                    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
                },
            },
            UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT},
        },
    };

    struct Token(HANDLE);

    impl Drop for Token {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    fn process_token() -> Result<Token, ContextError> {
        let mut thread_token = HANDLE::default();
        match unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut thread_token) } {
            Ok(()) => {
                let _ = unsafe { CloseHandle(thread_token) };
                return Err(ContextError::ImpersonationUnsupported);
            }
            Err(error) if error.code() == HRESULT::from_win32(ERROR_NO_TOKEN.0) => {}
            Err(_) => return Err(ContextError::TokenUnavailable),
        }
        let mut handle = HANDLE::default();
        unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_IMPERSONATE,
                &mut handle,
            )
        }
        .map_err(|_| ContextError::TokenUnavailable)?;
        Ok(Token(handle))
    }

    fn user_sid(token: HANDLE) -> Result<UserSid, ContextError> {
        let mut bytes = 0u32;
        let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut bytes) };
        if bytes < mem::size_of::<TOKEN_USER>() as u32 || bytes > 65_536 {
            return Err(ContextError::TokenUnavailable);
        }
        // u64 storage provides sufficient alignment for TOKEN_USER and SID.
        let mut storage = vec![0u64; (bytes as usize).div_ceil(mem::size_of::<u64>())];
        let start = storage.as_mut_ptr() as usize;
        let end = start
            .checked_add(storage.len() * mem::size_of::<u64>())
            .ok_or(ContextError::InvalidSid)?;
        unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(storage.as_mut_ptr().cast()),
                bytes,
                &mut bytes,
            )
        }
        .map_err(|_| ContextError::TokenUnavailable)?;
        let user = unsafe { &*(storage.as_ptr().cast::<TOKEN_USER>()) };
        let sid = user.User.Sid;
        let sid_start = sid.0 as usize;
        // Verify the fixed SID header is in the returned buffer before asking
        // Windows to inspect it; then check the full SID before hashing it.
        if sid_start < start || sid_start.checked_add(8).is_none_or(|value| value > end) {
            return Err(ContextError::InvalidSid);
        }
        let subauthority_count = unsafe { *(sid_start as *const u8).add(1) } as usize;
        let expected_length = 8 + subauthority_count * 4;
        if expected_length > 256
            || sid_start
                .checked_add(expected_length)
                .is_none_or(|value| value > end)
        {
            return Err(ContextError::InvalidSid);
        }
        if !unsafe { IsValidSid(sid) }.as_bool() {
            return Err(ContextError::InvalidSid);
        }
        let length = unsafe { GetLengthSid(sid) } as usize;
        if length != expected_length {
            return Err(ContextError::InvalidSid);
        }
        let sid_bytes = unsafe { slice::from_raw_parts(sid.0.cast::<u8>(), length) };
        let mut words = vec![0u32; length.div_ceil(mem::size_of::<u32>())];
        unsafe {
            std::ptr::copy_nonoverlapping(
                sid_bytes.as_ptr(),
                words.as_mut_ptr().cast::<u8>(),
                length,
            )
        };
        Ok(UserSid { words, length })
    }

    fn user_binding(token: HANDLE) -> Result<[u8; 32], ContextError> {
        Ok(hash_sid(user_sid(token)?.bytes()))
    }

    pub(super) fn verified_sid(context: &UserContext) -> Result<UserSid, ContextError> {
        let token = process_token()?;
        let sid = user_sid(token.0)?;
        if hash_sid(sid.bytes()) != context.user_binding {
            return Err(ContextError::ProcessUserMismatch);
        }
        Ok(sid)
    }

    fn hash_sid(sid_bytes: &[u8]) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"quota-maestro-user-binding-v1\0");
        hash.update(sid_bytes);
        hash.finalize().into()
    }

    struct SessionBuffer(PWSTR);

    impl Drop for SessionBuffer {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WTSFreeMemory(self.0 .0.cast()) };
            }
        }
    }

    fn session_string(session: u32, kind: WTS_INFO_CLASS) -> Result<String, ContextError> {
        let mut buffer = PWSTR::null();
        let mut bytes = 0u32;
        let result =
            unsafe { WTSQuerySessionInformationW(None, session, kind, &mut buffer, &mut bytes) };
        let allocation = SessionBuffer(buffer);
        result.map_err(|_| ContextError::InteractiveUserUnavailable)?;
        if allocation.0.is_null() || bytes < 2 || bytes > 4096 || bytes % 2 != 0 {
            return Err(ContextError::InteractiveUserUnavailable);
        }
        let units = unsafe { slice::from_raw_parts(allocation.0 .0, (bytes / 2) as usize) };
        let end = units
            .iter()
            .position(|unit| *unit == 0)
            .ok_or(ContextError::InteractiveUserUnavailable)?;
        String::from_utf16(&units[..end]).map_err(|_| ContextError::InteractiveUserUnavailable)
    }

    fn session_account_binding(name: &str, domain: &str) -> Result<[u8; 32], ContextError> {
        if name.is_empty() || name.contains('\\') || domain.contains('\\') {
            return Err(ContextError::InteractiveUserUnavailable);
        }
        let account = if domain.is_empty() {
            name.to_owned()
        } else {
            format!("{domain}\\{name}")
        };
        let account: Vec<u16> = account.encode_utf16().chain(Some(0)).collect();
        let mut sid_size = 0u32;
        let mut domain_size = 0u32;
        let mut kind = SID_NAME_USE(0);
        let first = unsafe {
            LookupAccountNameW(
                PCWSTR::null(),
                PCWSTR(account.as_ptr()),
                None,
                &mut sid_size,
                None,
                &mut domain_size,
                &mut kind,
            )
        };
        if !matches!(first, Err(ref error) if error.code() == HRESULT::from_win32(ERROR_INSUFFICIENT_BUFFER.0))
            || sid_size < 8
            || sid_size > 256
            || domain_size > 4096
        {
            return Err(ContextError::InteractiveUserUnavailable);
        }
        let mut sid = vec![0u64; (sid_size as usize).div_ceil(mem::size_of::<u64>())];
        let mut referenced_domain = vec![0u16; (domain_size as usize).max(1)];
        let sid_ptr = PSID(sid.as_mut_ptr().cast());
        unsafe {
            LookupAccountNameW(
                PCWSTR::null(),
                PCWSTR(account.as_ptr()),
                Some(sid_ptr),
                &mut sid_size,
                Some(PWSTR(referenced_domain.as_mut_ptr())),
                &mut domain_size,
                &mut kind,
            )
        }
        .map_err(|_| ContextError::InteractiveUserUnavailable)?;
        if kind != SidTypeUser || !unsafe { IsValidSid(sid_ptr) }.as_bool() {
            return Err(ContextError::InteractiveUserUnavailable);
        }
        let length = unsafe { GetLengthSid(sid_ptr) } as usize;
        if length == 0 || length > sid.len() * mem::size_of::<u64>() {
            return Err(ContextError::InteractiveUserUnavailable);
        }
        Ok(hash_sid(unsafe {
            slice::from_raw_parts(sid.as_ptr().cast::<u8>(), length)
        }))
    }

    pub fn verify_interactive(context: &UserContext) -> Result<(), ContextError> {
        let token = process_token()?;
        if user_binding(token.0)? != context.user_binding {
            return Err(ContextError::InteractiveUserMismatch);
        }
        let mut session = 0u32;
        let mut returned = 0u32;
        unsafe {
            GetTokenInformation(
                token.0,
                TokenSessionId,
                Some((&mut session as *mut u32).cast()),
                mem::size_of::<u32>() as u32,
                &mut returned,
            )
        }
        .map_err(|_| ContextError::InteractiveUserUnavailable)?;
        if session == 0 || returned != mem::size_of::<u32>() as u32 {
            return Err(ContextError::InteractiveUserUnavailable);
        }
        let name = session_string(session, WTSUserName)?;
        let domain = session_string(session, WTSDomainName)?;
        let session_binding = session_account_binding(&name, &domain)?;
        if session_binding != context.user_binding {
            return Err(ContextError::InteractiveUserMismatch);
        }
        Ok(())
    }

    fn local_app_data(token: HANDLE) -> Result<PathBuf, ContextError> {
        let value =
            unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, Some(token)) }
                .map_err(|_| ContextError::KnownFolderUnavailable)?;
        if value.is_null() {
            return Err(ContextError::KnownFolderUnavailable);
        }
        let text = unsafe { value.to_string() };
        unsafe { CoTaskMemFree(Some(value.0.cast())) };
        let path = PathBuf::from(text.map_err(|_| ContextError::KnownFolderUnavailable)?);
        if !path.is_absolute() || path.as_os_str().is_empty() {
            return Err(ContextError::KnownFolderUnavailable);
        }
        Ok(path)
    }

    pub fn current() -> Result<UserContext, ContextError> {
        let token = process_token()?;
        let user_binding = user_binding(token.0)?;
        let local_app_data = local_app_data(token.0)?;
        // Keep the token alive through both queries, then discard it.
        drop(token);
        Ok(UserContext {
            user_binding,
            local_app_data,
        })
    }
}

#[cfg(windows)]
pub fn current_user_context() -> Result<UserContext, ContextError> {
    windows_impl::current()
}

#[cfg(windows)]
pub(crate) fn verified_current_user_sid(context: &UserContext) -> Result<UserSid, ContextError> {
    windows_impl::verified_sid(context)
}

/// Read-only interactive-session check. Account resolution can involve a
/// domain controller and is not time-bounded here; production callers must
/// isolate it behind a bounded worker before enabling any migration writes.
#[cfg(windows)]
pub fn verify_interactive_user(context: &UserContext) -> Result<(), ContextError> {
    windows_impl::verify_interactive(context)
}

#[cfg(not(windows))]
pub fn verify_interactive_user(_context: &UserContext) -> Result<(), ContextError> {
    Err(ContextError::InteractiveUserUnavailable)
}

#[cfg(not(windows))]
pub fn current_user_context() -> Result<UserContext, ContextError> {
    Err(ContextError::TokenUnavailable)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{os::windows::ffi::OsStrExt, process::Command};

    fn path_hash(path: &std::path::Path) -> String {
        let mut hash = Sha256::new();
        for unit in path.as_os_str().encode_wide() {
            hash.update(unit.to_le_bytes());
        }
        hash.finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn binding_hex(value: [u8; 32]) -> String {
        value.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn user_context_ignores_a_changed_localappdata_environment() {
        let original = current_user_context().expect("Current user context unavailable");
        assert!(original.local_app_data().is_absolute());
        assert_ne!(original.user_binding(), [0; 32]);
        let record =
            crate::journal::Journal::new_for_user(&original, crate::journal::Origin::Legacy)
                .unwrap();
        let other =
            crate::journal::Journal::new_for_user(&original, crate::journal::Origin::Legacy)
                .unwrap();
        assert_ne!(record.transaction_id(), other.transaction_id());
        assert_eq!(
            crate::journal::Journal::decode_for_user(&record.encode().unwrap(), &original).unwrap(),
            record
        );
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "user_context::tests::child_with_fake_environment",
            ])
            .env("LOCALAPPDATA", r"C:\quota-maestro-fake-localappdata")
            .env("QM_CONTEXT_TEST_CHILD", "1")
            .env(
                "QM_CONTEXT_EXPECTED_PATH",
                path_hash(original.local_app_data()),
            )
            .env(
                "QM_CONTEXT_EXPECTED_USER",
                binding_hex(original.user_binding()),
            )
            .output()
            .expect("Could not run isolated identity test");
        assert!(output.status.success(), "Isolated identity test failed");
    }

    #[test]
    fn child_with_fake_environment() {
        if std::env::var_os("QM_CONTEXT_TEST_CHILD").is_none() {
            return;
        }
        let context = current_user_context().expect("Current user context unavailable");
        assert_eq!(
            Some(path_hash(context.local_app_data())),
            std::env::var("QM_CONTEXT_EXPECTED_PATH").ok()
        );
        assert_eq!(
            Some(binding_hex(context.user_binding())),
            std::env::var("QM_CONTEXT_EXPECTED_USER").ok()
        );
    }

    #[test]
    fn another_binding_is_rejected_without_querying_a_session() {
        let context = UserContext::for_test([0; 32]);
        assert_eq!(
            verify_interactive_user(&context),
            Err(ContextError::InteractiveUserMismatch)
        );
    }

    #[test]
    #[ignore = "Requires a real interactive Windows session; reads no user data files"]
    fn interactive_session_matches_current_process_user() {
        let context = current_user_context().expect("Current user context unavailable");
        verify_interactive_user(&context).expect("Interactive user could not be verified");
    }
}
