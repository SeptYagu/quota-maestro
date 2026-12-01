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
}

#[cfg(windows)]
mod windows_impl {
    use super::{ContextError, UserContext};
    use sha2::{Digest, Sha256};
    use std::{mem, path::PathBuf, slice};
    use windows::{
        core::HRESULT,
        Win32::{
            Foundation::{CloseHandle, ERROR_NO_TOKEN, HANDLE},
            Security::{
                GetLengthSid, GetTokenInformation, IsValidSid, TokenUser, TOKEN_IMPERSONATE,
                TOKEN_QUERY, TOKEN_USER,
            },
            System::{
                Com::CoTaskMemFree,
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

    fn user_binding(token: HANDLE) -> Result<[u8; 32], ContextError> {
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
        let mut hash = Sha256::new();
        hash.update(b"quota-maestro-user-binding-v1\0");
        hash.update(sid_bytes);
        Ok(hash.finalize().into())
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
        let record = crate::journal::Journal::new_for_user(&original).unwrap();
        let other = crate::journal::Journal::new_for_user(&original).unwrap();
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
}
