//! Restricted DACL prototype for newly created staging objects.
//!
//! This does not defend against other processes under the same account,
//! privileged administrators, token replacement, filesystem races, or prove
//! the intended interactive user. It does not copy source ACLs or authorize
//! publication. SID and descriptor buffers must never be logged.

use crate::user_context::{verified_current_user_sid, UserContext, UserSid};
use std::{ffi::c_void, mem, ptr};
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::{LocalFree, HANDLE, HLOCAL},
        Security::{
            AclSizeInformation,
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
            },
            EqualSid, GetAce, GetAclInformation, GetSecurityDescriptorControl, IsValidAcl,
            IsValidSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION,
            DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
            SE_DACL_PROTECTED,
        },
        Storage::FileSystem::FILE_ALL_ACCESS,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AclError {
    Identity,
    Descriptor,
    Access,
    Unexpected,
}

struct LocalAllocation(*mut c_void);
impl Drop for LocalAllocation {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0))) };
        }
    }
}

pub(crate) struct PrivateAcl {
    sid: UserSid,
    descriptor: LocalAllocation,
}

impl PrivateAcl {
    pub(crate) fn new(user: &UserContext) -> Result<Self, AclError> {
        let sid = verified_current_user_sid(user).map_err(|_| AclError::Identity)?;
        let mut string_sid = PWSTR::null();
        unsafe { ConvertSidToStringSidW(sid.as_psid(), &mut string_sid) }
            .map_err(|_| AclError::Descriptor)?;
        let string_guard = LocalAllocation(string_sid.0.cast());
        let text = unsafe { string_sid.to_string() }.map_err(|_| AclError::Descriptor)?;
        let sddl = format!("O:{text}D:P(A;OICI;FA;;;{text})");
        let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let result = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(wide.as_ptr()),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        };
        let allocation = LocalAllocation(descriptor.0);
        drop(string_guard);
        result.map_err(|_| AclError::Descriptor)?;
        if allocation.0.is_null() {
            return Err(AclError::Descriptor);
        }
        Ok(Self {
            sid,
            descriptor: allocation,
        })
    }

    pub(crate) fn descriptor(&self) -> *mut c_void {
        self.descriptor.0
    }

    /// Verify the current process identity, owner, protected DACL and its only
    /// allow ACE before any staged content is written. SACL is not inspected.
    pub(crate) fn validate(
        &self,
        handle: HANDLE,
        user: &UserContext,
        directory: bool,
    ) -> Result<(), AclError> {
        let current = verified_current_user_sid(user).map_err(|_| AclError::Identity)?;
        unsafe { EqualSid(self.sid.as_psid(), current.as_psid()) }
            .map_err(|_| AclError::Identity)?;
        let mut owner = PSID::default();
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let result = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                Some(&mut dacl),
                None,
                Some(&mut descriptor),
            )
        };
        let guard = LocalAllocation(descriptor.0);
        if result.0 != 0 || guard.0.is_null() || owner.0.is_null() || dacl.is_null() {
            return Err(AclError::Access);
        }
        unsafe { EqualSid(owner, self.sid.as_psid()) }.map_err(|_| AclError::Unexpected)?;
        let mut control = 0u16;
        let mut revision = 0u32;
        unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) }
            .map_err(|_| AclError::Access)?;
        if control & SE_DACL_PROTECTED.0 == 0 || !unsafe { IsValidAcl(dacl) }.as_bool() {
            return Err(AclError::Unexpected);
        }
        let mut info = ACL_SIZE_INFORMATION::default();
        unsafe {
            GetAclInformation(
                dacl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        }
        .map_err(|_| AclError::Access)?;
        if info.AceCount != 1 {
            return Err(AclError::Unexpected);
        }
        let mut ace_ptr: *mut c_void = ptr::null_mut();
        unsafe { GetAce(dacl, 0, &mut ace_ptr) }.map_err(|_| AclError::Access)?;
        if ace_ptr.is_null() {
            return Err(AclError::Unexpected);
        }
        let header = unsafe { ace_ptr.cast::<ACE_HEADER>().read_unaligned() };
        let sid_offset = mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
        let size = usize::from(header.AceSize);
        if size < sid_offset + 8 {
            return Err(AclError::Unexpected);
        }
        let mask = unsafe { ace_ptr.cast::<u8>().add(4).cast::<u32>().read_unaligned() };
        // ACE type 0 is ACCESS_ALLOWED_ACE_TYPE. Reject inherit-only,
        // no-propagate and inherited flags; child objects get explicit ACLs.
        if header.AceType != 0
            || mask != FILE_ALL_ACCESS.0
            || header.AceFlags & !0x03 != 0
            || (directory && header.AceFlags & 0x03 != 0x03)
        {
            return Err(AclError::Unexpected);
        }
        let sid_ptr = unsafe { ace_ptr.cast::<u8>().add(sid_offset) };
        let subauthorities = unsafe { *sid_ptr.add(1) } as usize;
        let sid_len = 8usize
            .checked_add(subauthorities.checked_mul(4).ok_or(AclError::Unexpected)?)
            .ok_or(AclError::Unexpected)?;
        if sid_len != size - sid_offset {
            return Err(AclError::Unexpected);
        }
        let ace_sid = PSID(sid_ptr.cast());
        if !unsafe { IsValidSid(ace_sid) }.as_bool() {
            return Err(AclError::Unexpected);
        }
        unsafe { EqualSid(ace_sid, self.sid.as_psid()) }.map_err(|_| AclError::Unexpected)?;
        Ok(())
    }
}
