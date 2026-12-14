//! Dormant client-side authentication of the fixed Wake install broker.
//!
//! Connecting to a named pipe grants no trust in its server. This module sends
//! no application bytes until the *connected instance* is bound to the fixed
//! running SCM service, a live pinned process, its restricted LocalSystem
//! service token, the protected image snapshot, and the exact pipe DACL.
//! The first approval write consumes the guard and repeats that attestation.
//! This is transport identity only: it does not verify an approval, provision a
//! service, receive a broker result, or authorize installation.
//!
//! The public Windows APIs expose the process image path, not the historical
//! image-section file object. The protected image hash is corroboration under
//! the separately reviewed bootstrap/ACL boundary, not loaded-image proof.

use crate::{
    Result,
    install_broker_approval::ObjectIdentityV1,
    install_broker_endpoint::FIXED_BROKER_PIPE_NAME,
    install_broker_offline_pins::OfflineObjectPinV2,
    install_broker_offline_v2::FullFileIdentityV2,
    install_broker_policy::{BrokerProtectedPolicyV1, load_fixed_broker_policy_read_only},
    install_broker_preflight::{SERVICE_IMAGE, SERVICE_NAME, inspect_fixed_broker_read_only},
};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, c_void},
    fs::File,
    io::{Read, Seek, SeekFrom},
    mem::{offset_of, size_of},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
    time::{Duration, Instant},
};

const SYSTEM_SID: &str = "S-1-5-18";
const SYSTEM_SID_BYTES: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
const SERVICE_SID_PREFIX: &str = "S-1-5-80-";
const PIPE_CLIENT_ACCESS: u32 = 0x0012_0083; // no FILE_CREATE_PIPE_INSTANCE (0x4)
const PIPE_SERVER_FULL_ACCESS: u32 = 0x001f_01ff;
const FILE_READ_DATA: u32 = 1;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const READ_CONTROL: u32 = 0x0002_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_SHARE_READ: u32 = 1;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
const SECURITY_IMPERSONATION: u32 = 0x0002_0000;
const SC_MANAGER_CONNECT: u32 = 1;
const SERVICE_QUERY_STATUS: u32 = 4;
const SERVICE_STOPPED: u32 = 1;
const SERVICE_STOP_PENDING: u32 = 3;
const SERVICE_RUNNING: u32 = 4;
const SERVICE_WIN32_OWN_PROCESS: u32 = 0x10;
const SC_STATUS_PROCESS_INFO: u32 = 0;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const TOKEN_QUERY: u32 = 8;
const TOKEN_USER: u32 = 1;
const TOKEN_GROUPS: u32 = 2;
const TOKEN_TYPE: u32 = 8;
const TOKEN_RESTRICTED_SIDS: u32 = 11;
const TOKEN_SESSION_ID: u32 = 12;
const TOKEN_HAS_RESTRICTIONS: u32 = 21;
const TOKEN_INTEGRITY_LEVEL: u32 = 25;
const TOKEN_IS_APP_CONTAINER: u32 = 29;
const TOKEN_PRIMARY: u32 = 1;
const SE_GROUP_ENABLED: u32 = 4;
const SYSTEM_INTEGRITY_RID: u32 = 0x4000;
const PIPE_TYPE_MESSAGE: u32 = 4;
const PIPE_SERVER_END: u32 = 1;
const OWNER_SECURITY_INFORMATION: u32 = 1;
const DACL_SECURITY_INFORMATION: u32 = 4;
const SE_KERNEL_OBJECT: u32 = 6;
const SE_DACL_PRESENT: u16 = 4;
const SE_DACL_PROTECTED: u16 = 0x1000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const MAX_IMAGE_BYTES: u64 = 80 * 1024 * 1024;
const MAX_APPROVAL_BYTES: usize = 16 * 1024;
const MAX_TOKEN_BYTES: usize = 64 * 1024;
const MAX_TOKEN_GROUPS: usize = 256;
const MAX_SID_BYTES: usize = 68;
const MAX_SECURITY_CHARS: usize = 2048;
const WRITE_TIMEOUT_MS: u32 = 5000;
const ERROR_IO_PENDING: u32 = 997;
const LOCAL_PIPE_START_WAIT: Duration = Duration::from_secs(2);
const LOCAL_PIPE_POLL_INTERVAL: Duration = Duration::from_millis(50);
const LOCAL_BROKER_EXIT_WAIT: Duration = Duration::from_secs(15);
const ERROR_FILE_NOT_FOUND: i32 = 2;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;
const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct FileTime {
    low: u32,
    high: u32,
}

impl FileTime {
    fn as_u64(self) -> u64 {
        (u64::from(self.high) << 32) | u64::from(self.low)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct FileInfo {
    attributes: u32,
    creation_low: u32,
    creation_high: u32,
    access_low: u32,
    access_high: u32,
    write_low: u32,
    write_high: u32,
    volume: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

impl FileInfo {
    fn identity(self) -> ObjectIdentityV1 {
        ObjectIdentityV1 {
            volume_serial: self.volume,
            file_index_high: self.index_high,
            file_index_low: self.index_low,
        }
    }

    fn length(self) -> u64 {
        (u64::from(self.size_high) << 32) | u64::from(self.size_low)
    }

    fn stable_with(self, other: Self) -> bool {
        self.attributes == other.attributes
            && self.creation_low == other.creation_low
            && self.creation_high == other.creation_high
            && self.write_low == other.write_low
            && self.write_high == other.write_high
            && self.volume == other.volume
            && self.size_high == other.size_high
            && self.size_low == other.size_low
            && self.links == other.links
            && self.index_high == other.index_high
            && self.index_low == other.index_low
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ServiceStatusProcess {
    service_type: u32,
    current_state: u32,
    controls_accepted: u32,
    win32_exit_code: u32,
    service_specific_exit_code: u32,
    check_point: u32,
    wait_hint: u32,
    process_id: u32,
    service_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SidAndAttributes {
    sid: *mut c_void,
    attributes: u32,
}

#[repr(C)]
struct TokenGroupsOne {
    count: u32,
    groups: [SidAndAttributes; 1],
}

#[repr(C)]
#[derive(Default)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: *mut c_void,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> *mut c_void;
    fn GetProcessId(process: *mut c_void) -> u32;
    fn GetSystemTimeAsFileTime(time: *mut FileTime);
    fn GetProcessTimes(
        process: *mut c_void,
        creation: *mut FileTime,
        exit: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> i32;
    fn QueryFullProcessImageNameW(
        process: *mut c_void,
        flags: u32,
        name: *mut u16,
        length: *mut u32,
    ) -> i32;
    fn GetNamedPipeServerProcessId(pipe: *mut c_void, process_id: *mut u32) -> i32;
    fn GetNamedPipeServerSessionId(pipe: *mut c_void, session_id: *mut u32) -> i32;
    fn GetNamedPipeInfo(
        pipe: *mut c_void,
        flags: *mut u32,
        out_size: *mut u32,
        in_size: *mut u32,
        instances: *mut u32,
    ) -> i32;
    fn GetFileInformationByHandle(handle: *mut c_void, info: *mut FileInfo) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, timeout: u32) -> u32;
    fn CreateEventW(
        security: *mut c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> *mut c_void;
    fn WriteFile(
        file: *mut c_void,
        buffer: *const c_void,
        length: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn GetOverlappedResult(
        file: *mut c_void,
        overlapped: *mut Overlapped,
        transferred: *mut u32,
        wait: i32,
    ) -> i32;
    fn CancelIoEx(file: *mut c_void, overlapped: *mut Overlapped) -> i32;
    fn GetLastError() -> u32;
    fn LocalFree(value: *mut c_void) -> *mut c_void;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenSCManagerW(machine: *const u16, database: *const u16, access: u32) -> *mut c_void;
    fn OpenServiceW(manager: *mut c_void, name: *const u16, access: u32) -> *mut c_void;
    fn QueryServiceStatusEx(
        service: *mut c_void,
        level: u32,
        buffer: *mut u8,
        size: u32,
        needed: *mut u32,
    ) -> i32;
    fn CloseServiceHandle(handle: *mut c_void) -> i32;
    fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
    fn GetTokenInformation(
        token: *mut c_void,
        class: u32,
        buffer: *mut c_void,
        size: u32,
        needed: *mut u32,
    ) -> i32;
    fn ConvertStringSidToSidW(value: *const u16, sid: *mut *mut c_void) -> i32;
    fn GetLengthSid(sid: *mut c_void) -> u32;
    fn GetSecurityInfo(
        handle: *mut c_void,
        object_type: u32,
        information: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        dacl: *mut *mut c_void,
        sacl: *mut *mut c_void,
        descriptor: *mut *mut c_void,
    ) -> u32;
    fn GetSecurityDescriptorControl(
        descriptor: *mut c_void,
        control: *mut u16,
        revision: *mut u32,
    ) -> i32;
    fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
        descriptor: *mut c_void,
        revision: u32,
        information: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
}

struct ServiceHandle(*mut c_void);

impl Drop for ServiceHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain([0]).collect()
}

fn owned(raw: *mut c_void, error: &'static str) -> Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        Err(error.into())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }
}

fn service_handle(raw: *mut c_void, error: &'static str) -> Result<ServiceHandle> {
    if raw.is_null() {
        Err(error.into())
    } else {
        Ok(ServiceHandle(raw))
    }
}

fn expected_pipe_sddl(service_sid: &str, operator_sid: &str) -> Result<String> {
    if !service_sid.starts_with(SERVICE_SID_PREFIX)
        || !service_sid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'-' || byte == b'S')
        || !operator_sid.starts_with("S-1-")
        || !operator_sid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'-' || byte == b'S')
        || operator_sid == SYSTEM_SID
        || operator_sid == service_sid
        || PIPE_CLIENT_ACCESS & 4 != 0
    {
        return Err("WAKE_BROKER_CLIENT_POLICY_INVALID".into());
    }
    Ok(format!(
        "O:{SYSTEM_SID}D:P(A;;0x{PIPE_SERVER_FULL_ACCESS:08X};;;{SYSTEM_SID})(A;;0x{PIPE_SERVER_FULL_ACCESS:08X};;;{service_sid})(A;;0x{PIPE_CLIENT_ACCESS:08X};;;{operator_sid})"
    ))
}

fn descriptor_text(descriptor: *mut c_void) -> Result<String> {
    let mut raw = ptr::null_mut();
    let mut length = 0;
    if unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            1,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut raw,
            &mut length,
        )
    } == 0
        || raw.is_null()
        || length == 0
        || length as usize > MAX_SECURITY_CHARS
    {
        if !raw.is_null() {
            unsafe { LocalFree(raw.cast()) };
        }
        return Err("WAKE_BROKER_CLIENT_PIPE_SECURITY_INVALID".into());
    }
    let allocation = LocalAllocation(raw.cast());
    let units = unsafe { std::slice::from_raw_parts(allocation.0.cast::<u16>(), length as usize) };
    String::from_utf16(units).map_err(|_| "WAKE_BROKER_CLIENT_PIPE_SECURITY_INVALID".into())
}

fn canonical_sddl(value: &str) -> Result<String> {
    let mut raw = ptr::null_mut();
    let mut size = 0;
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(value).as_ptr(),
            1,
            &mut raw,
            &mut size,
        )
    } == 0
        || raw.is_null()
        || size == 0
        || size > 4096
    {
        if !raw.is_null() {
            unsafe { LocalFree(raw) };
        }
        return Err("WAKE_BROKER_CLIENT_PIPE_SECURITY_INVALID".into());
    }
    descriptor_text(LocalAllocation(raw).0)
}

fn pipe_security_text(pipe: &OwnedHandle) -> Result<(String, bool)> {
    let mut owner = ptr::null_mut();
    let mut dacl = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    if unsafe {
        GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut descriptor,
        )
    } != 0
        || owner.is_null()
        || dacl.is_null()
        || descriptor.is_null()
    {
        if !descriptor.is_null() {
            unsafe { LocalFree(descriptor) };
        }
        return Err("WAKE_BROKER_CLIENT_PIPE_SECURITY_INVALID".into());
    }
    let allocation = LocalAllocation(descriptor);
    let mut control = 0;
    let mut revision = 0;
    if unsafe { GetSecurityDescriptorControl(allocation.0, &mut control, &mut revision) } == 0
        || control & SE_DACL_PRESENT == 0
    {
        return Err("WAKE_BROKER_CLIENT_PIPE_SECURITY_INVALID".into());
    }
    Ok((
        descriptor_text(allocation.0)?,
        control & SE_DACL_PROTECTED != 0,
    ))
}

fn exact_pipe_security(pipe: &OwnedHandle, expected: &str) -> Result<String> {
    let (actual, protected) = pipe_security_text(pipe)?;
    if !protected || actual != canonical_sddl(expected)? {
        return Err("WAKE_BROKER_CLIENT_PIPE_SECURITY_MISMATCH".into());
    }
    Ok(actual)
}

fn fixed_service() -> Result<ServiceHandle> {
    let manager = service_handle(
        unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) },
        "WAKE_BROKER_CLIENT_SCM_UNAVAILABLE",
    )?;
    service_handle(
        unsafe { OpenServiceW(manager.0, wide(SERVICE_NAME).as_ptr(), SERVICE_QUERY_STATUS) },
        "WAKE_BROKER_CLIENT_SERVICE_UNAVAILABLE",
    )
}

fn service_status(service: &ServiceHandle) -> Result<ServiceStatusProcess> {
    let mut status = ServiceStatusProcess::default();
    let mut needed = 0;
    if unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            (&mut status as *mut ServiceStatusProcess).cast(),
            size_of::<ServiceStatusProcess>() as u32,
            &mut needed,
        )
    } == 0
        || needed > size_of::<ServiceStatusProcess>() as u32
    {
        return Err("WAKE_BROKER_CLIENT_SERVICE_STATUS_INVALID".into());
    }
    Ok(status)
}

fn service_matches(status: &ServiceStatusProcess, server_pid: u32) -> bool {
    server_pid != 0
        && status.current_state == SERVICE_RUNNING
        && status.service_type == SERVICE_WIN32_OWN_PROCESS
        && status.process_id == server_pid
        && status.service_flags == 0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LocalBrokerExit {
    process_exited: bool,
    service_stopped: bool,
}

fn observe_local_broker_exit(
    process: &impl AsRawHandle,
    pid: u32,
    budget: Duration,
    mut read_status: impl FnMut() -> Result<ServiceStatusProcess>,
) -> LocalBrokerExit {
    let deadline = Instant::now() + budget;
    let wait_ms = budget.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    if unsafe { WaitForSingleObject(process.as_raw_handle(), wait_ms) } != WAIT_OBJECT_0 {
        return LocalBrokerExit::default();
    }
    let mut exit = LocalBrokerExit {
        process_exited: true,
        service_stopped: false,
    };
    loop {
        let Ok(status) = read_status() else {
            return exit;
        };
        if status.service_type != SERVICE_WIN32_OWN_PROCESS || status.service_flags != 0 {
            return exit;
        }
        if status.current_state == SERVICE_STOPPED {
            exit.service_stopped = status.process_id == 0;
            return exit;
        }
        if status.process_id != pid
            || !matches!(status.current_state, SERVICE_RUNNING | SERVICE_STOP_PENDING)
        {
            return exit;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return exit;
        }
        std::thread::sleep(remaining.min(LOCAL_PIPE_POLL_INTERVAL));
    }
}

fn connected_server(pipe: &OwnedHandle) -> Result<u32> {
    let mut pid = 0;
    let mut session = u32::MAX;
    let mut flags = 0;
    let mut out_size = 0;
    let mut in_size = 0;
    let mut instances = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0
        || pid == 0
        || unsafe { GetNamedPipeServerSessionId(pipe.as_raw_handle(), &mut session) } == 0
        || session != 0
        || unsafe {
            GetNamedPipeInfo(
                pipe.as_raw_handle(),
                &mut flags,
                &mut out_size,
                &mut in_size,
                &mut instances,
            )
        } == 0
        || flags & PIPE_SERVER_END != 0
        || flags & PIPE_TYPE_MESSAGE == 0
        || instances != 1
    {
        return Err("WAKE_BROKER_CLIENT_PIPE_PEER_INVALID".into());
    }
    Ok(pid)
}

fn process_creation(process: &impl AsRawHandle) -> Result<u64> {
    let mut creation = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    if unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    } == 0
        || creation.as_u64() == 0
    {
        return Err("WAKE_BROKER_CLIENT_PROCESS_INVALID".into());
    }
    Ok(creation.as_u64())
}

fn require_live_process(process: &OwnedHandle, pid: u32, creation: u64) -> Result<()> {
    if unsafe { GetProcessId(process.as_raw_handle()) } != pid
        || unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_TIMEOUT
        || process_creation(process)? != creation
    {
        return Err("WAKE_BROKER_CLIENT_PROCESS_CHANGED".into());
    }
    Ok(())
}

fn pinned_process(pid: u32) -> Result<(OwnedHandle, u64)> {
    let process = owned(
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) },
        "WAKE_BROKER_CLIENT_PROCESS_UNAVAILABLE",
    )?;
    let creation = process_creation(&process)?;
    require_live_process(&process, pid, creation)?;
    Ok((process, creation))
}

fn exact_process_image_path(process: &OwnedHandle) -> Result<()> {
    // This is the process's recorded executable path, not an image-section ID.
    // The fixed protected file object is separately pinned and hashed below.
    let mut units = [0_u16; 512];
    let mut length = units.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, units.as_mut_ptr(), &mut length)
    } == 0
        || length == 0
        || length as usize >= units.len()
    {
        return Err("WAKE_BROKER_CLIENT_PROCESS_IMAGE_INVALID".into());
    }
    let path = String::from_utf16(&units[..length as usize])
        .map_err(|_| "WAKE_BROKER_CLIENT_PROCESS_IMAGE_INVALID")?;
    if !path.eq_ignore_ascii_case(SERVICE_IMAGE) {
        return Err("WAKE_BROKER_CLIENT_PROCESS_IMAGE_MISMATCH".into());
    }
    Ok(())
}

fn image_file_info(file: &File) -> Result<FileInfo> {
    let mut info = FileInfo::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        || info.links != 1
        || info.volume == 0
        || (info.index_high == 0 && info.index_low == 0)
        || info.length() == 0
        || info.length() > MAX_IMAGE_BYTES
    {
        return Err("WAKE_BROKER_CLIENT_IMAGE_OBJECT_INVALID".into());
    }
    Ok(info)
}

fn read_pinned_image(file: &mut File) -> Result<(FileInfo, String)> {
    let before = image_file_info(file)?;
    file.seek(SeekFrom::Start(0))
        .map_err(|_| "WAKE_BROKER_CLIENT_IMAGE_READ_FAILED")?;
    let mut bytes = Vec::with_capacity(before.length() as usize);
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "WAKE_BROKER_CLIENT_IMAGE_READ_FAILED")?;
    let after = image_file_info(file)?;
    if !before.stable_with(after) || bytes.len() as u64 != before.length() {
        return Err("WAKE_BROKER_CLIENT_IMAGE_OBJECT_CHANGED".into());
    }
    Ok((before, format!("{:x}", Sha256::digest(&bytes))))
}

fn open_fixed_image() -> Result<File> {
    let handle = owned(
        unsafe {
            CreateFileW(
                wide(SERVICE_IMAGE).as_ptr(),
                FILE_READ_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
                FILE_SHARE_READ, // prevent write/delete while this guard lives
                ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                ptr::null_mut(),
            )
        },
        "WAKE_BROKER_CLIENT_IMAGE_UNAVAILABLE",
    )?;
    Ok(File::from(handle))
}

fn query_token_blob(token: &OwnedHandle, class: u32) -> Result<Vec<u8>> {
    let mut needed = 0;
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if needed == 0 || needed as usize > MAX_TOKEN_BYTES {
        return Err("WAKE_BROKER_CLIENT_TOKEN_INVALID".into());
    }
    let mut bytes = vec![0_u8; needed as usize];
    let mut returned = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            bytes.as_mut_ptr().cast(),
            needed,
            &mut returned,
        )
    } == 0
        || returned == 0
        || returned > needed
    {
        return Err("WAKE_BROKER_CLIENT_TOKEN_INVALID".into());
    }
    bytes.truncate(returned as usize);
    Ok(bytes)
}

fn token_u32(token: &OwnedHandle, class: u32) -> Result<u32> {
    let bytes = query_token_blob(token, class)?;
    let array: [u8; 4] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| "WAKE_BROKER_CLIENT_TOKEN_INVALID")?;
    Ok(u32::from_le_bytes(array))
}

fn token_has_restrictions(token: &OwnedHandle) -> Result<bool> {
    // Current Windows has been observed to return one byte for class 21.
    let mut bytes = [0xa5_u8; 4];
    let mut returned = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TOKEN_HAS_RESTRICTIONS,
            bytes.as_mut_ptr().cast(),
            bytes.len() as u32,
            &mut returned,
        )
    } == 0
    {
        return Err("WAKE_BROKER_CLIENT_TOKEN_INVALID".into());
    }
    match returned {
        1 => Ok(bytes[0] != 0),
        4 => Ok(u32::from_le_bytes(bytes) != 0),
        _ => Err("WAKE_BROKER_CLIENT_TOKEN_INVALID".into()),
    }
}

fn checked_sid(blob: &[u8], entry: SidAndAttributes) -> Result<&[u8]> {
    let offset = entry
        .sid
        .addr()
        .checked_sub(blob.as_ptr().addr())
        .ok_or("WAKE_BROKER_CLIENT_TOKEN_INVALID")?;
    let head = blob
        .get(
            offset
                ..offset
                    .checked_add(8)
                    .ok_or("WAKE_BROKER_CLIENT_TOKEN_INVALID")?,
        )
        .ok_or("WAKE_BROKER_CLIENT_TOKEN_INVALID")?;
    let count = usize::from(head[1]);
    let length = 8 + count * 4;
    if head[0] != 1 || count == 0 || count > 15 || length > MAX_SID_BYTES {
        return Err("WAKE_BROKER_CLIENT_TOKEN_INVALID".into());
    }
    blob.get(
        offset
            ..offset
                .checked_add(length)
                .ok_or("WAKE_BROKER_CLIENT_TOKEN_INVALID")?,
    )
    .ok_or_else(|| "WAKE_BROKER_CLIENT_TOKEN_INVALID".into())
}

fn single_token_sid(bytes: &[u8]) -> Result<&[u8]> {
    if bytes.len() < size_of::<SidAndAttributes>() {
        return Err("WAKE_BROKER_CLIENT_TOKEN_INVALID".into());
    }
    let entry = unsafe { ptr::read_unaligned(bytes.as_ptr().cast::<SidAndAttributes>()) };
    checked_sid(bytes, entry)
}

fn group_contains(bytes: &[u8], expected: &[u8], require_enabled: bool) -> Result<bool> {
    if bytes.len() < offset_of!(TokenGroupsOne, groups) {
        return Err("WAKE_BROKER_CLIENT_TOKEN_INVALID".into());
    }
    let count = u32::from_le_bytes(
        bytes[..4]
            .try_into()
            .map_err(|_| "WAKE_BROKER_CLIENT_TOKEN_INVALID")?,
    ) as usize;
    if count == 0 || count > MAX_TOKEN_GROUPS {
        return Err("WAKE_BROKER_CLIENT_TOKEN_INVALID".into());
    }
    let start = offset_of!(TokenGroupsOne, groups);
    let end = start
        .checked_add(
            count
                .checked_mul(size_of::<SidAndAttributes>())
                .ok_or("WAKE_BROKER_CLIENT_TOKEN_INVALID")?,
        )
        .ok_or("WAKE_BROKER_CLIENT_TOKEN_INVALID")?;
    if end > bytes.len() {
        return Err("WAKE_BROKER_CLIENT_TOKEN_INVALID".into());
    }
    let mut found = false;
    for index in 0..count {
        let entry = unsafe {
            ptr::read_unaligned(
                bytes
                    .as_ptr()
                    .add(start + index * size_of::<SidAndAttributes>())
                    .cast::<SidAndAttributes>(),
            )
        };
        let sid = checked_sid(bytes, entry)?;
        if sid == expected && (!require_enabled || entry.attributes & SE_GROUP_ENABLED != 0) {
            found = true;
        }
    }
    Ok(found)
}

fn service_sid_bytes(value: &str) -> Result<Vec<u8>> {
    if !value.starts_with(SERVICE_SID_PREFIX) || value.len() > 128 {
        return Err("WAKE_BROKER_CLIENT_POLICY_INVALID".into());
    }
    let mut raw = ptr::null_mut();
    if unsafe { ConvertStringSidToSidW(wide(value).as_ptr(), &mut raw) } == 0 || raw.is_null() {
        return Err("WAKE_BROKER_CLIENT_POLICY_INVALID".into());
    }
    let allocation = LocalAllocation(raw);
    let length = unsafe { GetLengthSid(allocation.0) } as usize;
    if length == 0 || length > MAX_SID_BYTES {
        return Err("WAKE_BROKER_CLIENT_POLICY_INVALID".into());
    }
    Ok(unsafe { std::slice::from_raw_parts(allocation.0.cast::<u8>(), length) }.to_vec())
}

fn exact_process_token(process: &OwnedHandle, service_sid: &[u8]) -> Result<()> {
    let token = owned(
        {
            let mut raw = ptr::null_mut();
            if unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut raw) } == 0 {
                return Err("WAKE_BROKER_CLIENT_TOKEN_UNAVAILABLE".into());
            }
            raw
        },
        "WAKE_BROKER_CLIENT_TOKEN_UNAVAILABLE",
    )?;
    let user = query_token_blob(&token, TOKEN_USER)?;
    let integrity = query_token_blob(&token, TOKEN_INTEGRITY_LEVEL)?;
    let integrity_sid = single_token_sid(&integrity)?;
    if single_token_sid(&user)? != SYSTEM_SID_BYTES
        || token_u32(&token, TOKEN_TYPE)? != TOKEN_PRIMARY
        || token_u32(&token, TOKEN_SESSION_ID)? != 0
        || token_u32(&token, TOKEN_IS_APP_CONTAINER)? != 0
        || !token_has_restrictions(&token)?
        || integrity_sid.len() != 12
        || integrity_sid[2..8] != [0, 0, 0, 0, 0, 16]
        || u32::from_le_bytes(integrity_sid[8..12].try_into().expect("four bytes"))
            != SYSTEM_INTEGRITY_RID
        || !group_contains(&query_token_blob(&token, TOKEN_GROUPS)?, service_sid, true)?
        || !group_contains(
            &query_token_blob(&token, TOKEN_RESTRICTED_SIDS)?,
            service_sid,
            false,
        )?
    {
        return Err("WAKE_BROKER_CLIENT_TOKEN_MISMATCH".into());
    }
    Ok(())
}

/// Shared read-only attestation for the fixed service's live process object.
/// This does not prove which file object was mapped as its image section.
pub(crate) fn require_fixed_service_process_identity(
    process: &OwnedHandle,
    service_sid: &str,
) -> Result<()> {
    exact_process_image_path(process)?;
    exact_process_token(process, &service_sid_bytes(service_sid)?)
}

/// Owns the one connected pipe, pinned service process and fixed image until
/// the first approval write. It cannot be built from caller-provided identity.
pub struct FixedBrokerApprovalClient<'a> {
    policy: &'a BrokerProtectedPolicyV1,
    pipe: OwnedHandle,
    service: ServiceHandle,
    process: OwnedHandle,
    image: File,
    server_pid: u32,
    process_creation: u64,
    image_info: FileInfo,
    image_sha256: String,
    service_sid_bytes: Vec<u8>,
    pipe_sddl: String,
}

impl FixedBrokerApprovalClient<'_> {
    fn revalidate(&mut self) -> Result<()> {
        self.policy.revalidate()?;
        let snapshot = inspect_fixed_broker_read_only()?;
        if snapshot.service_image != self.image_info.identity()
            || snapshot.service_image_sha256 != self.image_sha256
            || connected_server(&self.pipe)? != self.server_pid
            || !service_matches(&service_status(&self.service)?, self.server_pid)
        {
            return Err("WAKE_BROKER_CLIENT_IDENTITY_CHANGED".into());
        }
        require_live_process(&self.process, self.server_pid, self.process_creation)?;
        exact_process_image_path(&self.process)?;
        exact_process_token(&self.process, &self.service_sid_bytes)?;
        let (info, digest) = read_pinned_image(&mut self.image)?;
        if !info.stable_with(self.image_info) || digest != self.image_sha256 {
            return Err("WAKE_BROKER_CLIENT_IMAGE_CHANGED".into());
        }
        if exact_pipe_security(&self.pipe, &self.pipe_sddl)? != self.pipe_sddl {
            return Err("WAKE_BROKER_CLIENT_PIPE_SECURITY_MISMATCH".into());
        }
        // These are last because a stopped/restarted service must be caught as
        // close as possible to the single WriteFile below.
        require_live_process(&self.process, self.server_pid, self.process_creation)?;
        if connected_server(&self.pipe)? != self.server_pid
            || !service_matches(&service_status(&self.service)?, self.server_pid)
        {
            return Err("WAKE_BROKER_CLIENT_IDENTITY_CHANGED".into());
        }
        Ok(())
    }

    /// Reattest and issue exactly one bounded approval-message write on this
    /// same pipe instance. A timeout or short write has indeterminate delivery;
    /// callers must never retry it as a new approval without ledger readback.
    /// The bytes are only transported: the fixed service still must authorize
    /// the operator, signature, stage and replay transaction independently.
    pub fn write_one_approval(mut self, approval: &[u8]) -> Result<()> {
        if approval.is_empty() || approval.len() > MAX_APPROVAL_BYTES {
            return Err("WAKE_BROKER_CLIENT_APPROVAL_SIZE_INVALID".into());
        }
        self.revalidate()?;
        write_one_message(&self.pipe, approval)
    }

    /// One native-operator submission and one bounded result on the same
    /// attested instance. A lost result is indeterminate, never retry authority.
    pub fn submit_same_state_approval_v3(mut self, approval: &[u8]) -> Result<serde_json::Value> {
        use std::os::windows::io::AsHandle;
        if approval.is_empty() || approval.len() > MAX_APPROVAL_BYTES {
            return Err("WAKE_BROKER_CLIENT_APPROVAL_SIZE_INVALID".into());
        }
        let request: serde_json::Value =
            serde_json::from_slice(approval).map_err(|_| "WAKE_SAME_STATE_REQUEST_INVALID")?;
        let payload = &request["payload"];
        if payload["schemaVersion"] != 3
            || !matches!(
                payload["operation"].as_str(),
                Some("SELECT_SAME_STATE_RELEASE" | "ROLLBACK_SAME_STATE_RELEASE")
            )
            || payload["approvalId"]
                .as_str()
                .is_none_or(|s| !crate::protocol::valid_id(s))
            || payload["installGeneration"].as_u64().is_none_or(|n| n == 0)
        {
            return Err("WAKE_SAME_STATE_REQUEST_INVALID".into());
        }
        self.revalidate()?;
        write_one_message(&self.pipe, approval)?;
        let raw = crate::install_broker_pipe_io::read_once(
            self.pipe.as_handle(),
            8192,
            std::time::Duration::from_secs(180),
            &std::sync::atomic::AtomicBool::new(false),
        )
        .map_err(|_| "WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY")?;
        let request_sha256 = format!("{:x}", Sha256::digest(approval));
        if let Some(code) =
            same_state_intake_refusal_code(&raw, &request_sha256, IntakeRefusalAuthority::Signed)
        {
            return Err(code.into());
        }
        let result: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|_| "WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY")?;
        if !same_state_complete_reply_matches(&result, payload, &request_sha256) {
            return Err("WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY".into());
        }
        // The original connected instance was attested before the only write.
        // Natural SCM exit after its reply is allowed; no reconnect or second
        // operator request is hidden behind result observation.
        Ok(result)
    }

    /// One enrolled local-user request on the same attested fixed instance.
    /// Client encoding checks supply no transaction authority; the broker must
    /// independently derive state, caller and protected-policy admission.
    pub fn submit_local_user_selection_v1(self, request: &[u8]) -> Result<serde_json::Value> {
        self.submit_local_user_selection(request, None)
    }

    fn submit_local_user_selection(
        mut self,
        request: &[u8],
        attempt: Option<LocalUpdateAttempt>,
    ) -> Result<serde_json::Value> {
        use std::os::windows::io::AsHandle;
        let payload = local_user_request_payload(request)?;
        let generation = payload["installGeneration"]
            .as_u64()
            .ok_or("WAKE_SAME_STATE_REQUEST_INVALID")?;
        let request_sha256 = format!("{:x}", Sha256::digest(request));
        self.policy.current_process_local_updater()?;
        let attempt = match attempt {
            Some(attempt) => attempt,
            None => LocalUpdateAttempt::for_policy(self.policy, generation, &request_sha256)?,
        };
        self.revalidate()?;
        let marker = attempt.record()?;
        // Recheck the enrolled caller and retained pipe peer immediately before
        // sending. Preserve the marker if this check or the response fails.
        self.policy.current_process_local_updater()?;
        require_live_process(&self.process, self.server_pid, self.process_creation)?;
        if connected_server(&self.pipe)? != self.server_pid
            || !service_matches(&service_status(&self.service)?, self.server_pid)
        {
            return Err("WAKE_BROKER_CLIENT_IDENTITY_CHANGED".into());
        }
        let write = write_one_message(&self.pipe, request);
        let raw = write.and_then(|()| {
            crate::install_broker_pipe_io::read_once(
                self.pipe.as_handle(),
                8192,
                Duration::from_secs(180),
                &std::sync::atomic::AtomicBool::new(false),
            )
        });
        let refusal = raw
            .as_ref()
            .ok()
            .and_then(|bytes| local_intake_refusal_code(bytes, &request_sha256));
        let reply = raw
            .as_ref()
            .ok()
            .and_then(|bytes| serde_json::from_slice(bytes).ok())
            .filter(|reply| local_user_complete_reply_matches(reply, &payload, &request_sha256));
        // Keep the exact connected process handle through cleanup. Release the
        // request pipe so an exiting service can observe client closure.
        drop(self.pipe);
        let owner_exit = observe_local_broker_exit(
            &self.process,
            self.server_pid,
            LOCAL_BROKER_EXIT_WAIT,
            || service_status(&self.service),
        );
        if let Some(code) = refusal {
            if let Ok(bytes) = &raw
                && self.policy.revalidate().is_ok()
            {
                // Failure to persist the proof keeps this generation fenced.
                // Return the exact server error regardless of local bookkeeping.
                let _ = attempt.record_refusal(&marker, bytes, owner_exit);
            }
            return Err(code.into());
        }
        drop((marker, attempt));
        if let Some(mut reply) = reply {
            reply["clientObservedBrokerExit"] = owner_exit.process_exited.into();
            reply["clientObservedBrokerStopped"] = owner_exit.service_stopped.into();
            return Ok(reply);
        }
        if owner_exit.service_stopped
            && self.policy.revalidate().is_ok()
            && let Ok(recorded) = crate::install_broker_ledger::inspect_fixed_same_state_result(
                generation,
                &request_sha256,
            )
            && let Some(recovered) =
                recovered_local_update_result(recorded, &payload, &request_sha256, owner_exit)
        {
            return Ok(recovered);
        }
        Err("WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY".into())
    }
}

fn local_update_completion_matches(
    record: &serde_json::Value,
    payload: &serde_json::Value,
    request_sha256: &str,
) -> bool {
    let Some(planned_selection) = payload["plannedSelectionSha256"].as_str() else {
        return false;
    };
    record["action"] == "install_broker_result"
        && record["state"] == "COMPLETE"
        && record["latestPhase"] == crate::install_broker_ledger::InstallPhaseV1::Complete.name()
        && payload["installGeneration"]
            .as_u64()
            .is_some_and(|generation| generation != 0)
        && record["installGeneration"] == payload["installGeneration"]
        && record["requestSha256"] == request_sha256
        && record["plannedSelectionSha256"] == planned_selection
        && record["replayAuthorized"] == false
        && record["liveAcceptanceVerified"] == false
        && record["lastRecordSha256"].as_str().is_some_and(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

fn recovered_local_update_result(
    record: serde_json::Value,
    payload: &serde_json::Value,
    request_sha256: &str,
    owner_exit: LocalBrokerExit,
) -> Option<serde_json::Value> {
    if !owner_exit.process_exited
        || !owner_exit.service_stopped
        || !local_update_completion_matches(&record, payload, request_sha256)
    {
        return None;
    }
    Some(serde_json::json!({
        "state":"WAKE_LOCAL_UPDATE_COMPLETE_RECOVERED_FROM_LEDGER",
        "recordedResult":record,
        "clientObservedBrokerExit":true,
        "clientObservedBrokerStopped":true,
        "replayAuthorized":false,
        "liveAcceptanceVerified":false
    }))
}

pub(crate) fn retained_local_update_result(
    record: serde_json::Value,
    payload: &serde_json::Value,
    request_sha256: &str,
) -> Option<serde_json::Value> {
    local_update_completion_matches(&record, payload, request_sha256).then(|| {
        serde_json::json!({
            "state":"WAKE_LOCAL_UPDATE_COMPLETE_RECORDED_ONLY",
            "recordedResult":record,
            "clientObservedBrokerExit":false,
            "clientObservedBrokerStopped":false,
            "currentSelectionVerified":false,
            "readOnly":true,
            "serviceStarted":false,
            "replayAuthorized":false,
            "liveAcceptanceVerified":false
        })
    })
}

#[cfg(test)]
pub(crate) fn recover_local_result_for_fixture(
    record: serde_json::Value,
    payload: &serde_json::Value,
    request_sha256: &str,
) -> Option<serde_json::Value> {
    recovered_local_update_result(
        record,
        payload,
        request_sha256,
        LocalBrokerExit {
            process_exited: true,
            service_stopped: true,
        },
    )
}

#[derive(Clone, Copy)]
pub(crate) enum IntakeRefusalAuthority {
    LocalUser,
    Signed,
}

impl IntakeRefusalAuthority {
    fn wire_name(self) -> &'static str {
        match self {
            Self::LocalUser => "LOCAL_USER_POLICY",
            Self::Signed => "SIGNED_V3",
        }
    }
}

fn allowed_same_state_intake_refusal(code: &str) -> Option<&'static str> {
    const CODES: &[&str] = &[
        "WAKE_SAME_STATE_CANDIDATE_INTAKE_UNAVAILABLE",
        "WAKE_SAME_STATE_REVIEW_INTAKE_UNAVAILABLE",
        "WAKE_SAME_STATE_REVIEW_INTAKE_UNTRUSTED",
        "WAKE_SAME_STATE_RECEIPT_MISMATCH",
        "WAKE_SAME_STATE_RECEIPT_SEMANTICS_INVALID",
        "HOST_INSTALL_ACCESS_DENIED",
        "HOST_INSTALL_ALREADY_RUNNING",
        "HOST_INSTALL_LEASE_UNAVAILABLE",
    ];
    CODES.iter().copied().find(|&candidate| candidate == code)
}

pub(crate) fn same_state_intake_refusal_reply(
    fresh_authority: Option<IntakeRefusalAuthority>,
    request_sha256: &str,
    error: &str,
) -> Option<serde_json::Value> {
    let authority = fresh_authority?;
    let code = allowed_same_state_intake_refusal(error)?;
    Some(serde_json::json!({
        "schemaVersion": 3,
        "authorization": authority.wire_name(),
        "phase": "REFUSED_BEFORE_INTENT",
        "requestSha256": request_sha256,
        "errorCode": code,
    }))
}

fn local_intake_refusal_code(raw: &[u8], request_sha256: &str) -> Option<&'static str> {
    same_state_intake_refusal_code(raw, request_sha256, IntakeRefusalAuthority::LocalUser)
}

fn same_state_intake_refusal_code(
    raw: &[u8],
    request_sha256: &str,
    authority: IntakeRefusalAuthority,
) -> Option<&'static str> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct Reply {
        schema_version: u64,
        authorization: String,
        phase: String,
        request_sha256: String,
        error_code: String,
    }
    let reply: Reply = serde_json::from_slice(raw).ok()?;
    if reply.schema_version != 3
        || reply.authorization != authority.wire_name()
        || reply.phase != "REFUSED_BEFORE_INTENT"
        || reply.request_sha256 != request_sha256
    {
        return None;
    }
    allowed_same_state_intake_refusal(&reply.error_code)
}

fn decode_local_user_request(
    request: &[u8],
) -> Result<crate::install_broker_approval::same_state::SameStateRootSelectionApprovalV3> {
    use crate::install_broker_approval::same_state::{
        SameStateRootSelectionApprovalV3, encode_local_user_selection_request_v1,
    };
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        authorization: String,
        payload: SameStateRootSelectionApprovalV3,
    }
    if request.is_empty() || request.len() > MAX_APPROVAL_BYTES {
        return Err("WAKE_BROKER_CLIENT_APPROVAL_SIZE_INVALID".into());
    }
    let decoded: Request =
        serde_json::from_slice(request).map_err(|_| "WAKE_SAME_STATE_REQUEST_INVALID")?;
    if decoded.authorization != "LOCAL_USER_POLICY"
        || encode_local_user_selection_request_v1(&decoded.payload)? != request
        || decoded.payload.schema_version != 3
        || !matches!(
            decoded.payload.operation.as_str(),
            "SELECT_SAME_STATE_RELEASE" | "ROLLBACK_SAME_STATE_RELEASE"
        )
        || !crate::protocol::valid_id(&decoded.payload.approval_id)
        || decoded.payload.install_generation == 0
    {
        return Err("WAKE_SAME_STATE_REQUEST_INVALID".into());
    }
    Ok(decoded.payload)
}

fn local_user_request_payload(request: &[u8]) -> Result<serde_json::Value> {
    serde_json::to_value(decode_local_user_request(request)?)
        .map_err(|_| "WAKE_SAME_STATE_REQUEST_INVALID".into())
}

/// Verify only the fixed receipt bundle with the same rules used by the broker.
/// This opens no endpoint and neither grants nor claims a request.
pub fn inspect_local_user_review_intake(request: &[u8]) -> Result<serde_json::Value> {
    let payload = decode_local_user_request(request)?;
    let policy = load_fixed_broker_policy_read_only()?;
    inspect_local_update_request(request, &payload, &policy, false)
}

/// Check a proposed fresh local update against actual pinned state before
/// starting the broker. A passing readback never classifies transport history.
pub fn inspect_fresh_local_user_update(request: &[u8]) -> Result<serde_json::Value> {
    let payload = decode_local_user_request(request)?;
    let policy = load_fixed_broker_policy_read_only()?;
    policy.current_process_local_updater()?;
    let request_sha256 = format!("{:x}", Sha256::digest(request));
    let _attempt =
        LocalUpdateAttempt::for_policy(&policy, payload.install_generation, &request_sha256)?;
    inspect_local_update_request(request, &payload, &policy, true)
}

/// Read the currently enrolled policy and prospective generation for a fresh
/// signed selection. Never opens the broker pipe or acquires a writable ledger.
pub fn inspect_fresh_signed_selection(request: &[u8]) -> Result<serde_json::Value> {
    if request.is_empty() || request.len() > MAX_APPROVAL_BYTES {
        return Err("WAKE_SAME_STATE_REQUEST_INVALID".into());
    }
    let outer: serde_json::Value =
        serde_json::from_slice(request).map_err(|_| "WAKE_SAME_STATE_REQUEST_INVALID")?;
    let payload: crate::install_broker_approval::same_state::SameStateRootSelectionApprovalV3 =
        serde_json::from_value(outer["payload"].clone())
            .map_err(|_| "WAKE_SAME_STATE_REQUEST_INVALID")?;
    if outer.get("authorization").is_some()
        || !outer["signatureHex"].as_str().is_some_and(|hex| {
            hex.len() == 128
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        || payload.schema_version != 3
        || payload.operation != "SELECT_SAME_STATE_RELEASE"
        || !crate::protocol::valid_id(&payload.approval_id)
        || payload.install_generation == 0
    {
        return Err("WAKE_SAME_STATE_REQUEST_INVALID".into());
    }
    let policy = load_fixed_broker_policy_read_only()?;
    policy.current_process_operator()?;
    let before = policy.readback()?;
    let request_sha256 = format!("{:x}", Sha256::digest(request));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "WAKE_SELECTION_TIME_INVALID")?
        .as_secs();
    crate::install_broker_ledger::with_fixed_fresh_same_state_readback(
        &before.protected_root,
        payload.install_generation,
        &request_sha256,
        now,
        |admission| {
            let pins = crate::runtime::SameStateReadPinsV3::observe_for_operation(
                &policy,
                admission,
                &payload.operation,
                &outer,
            )?;
            policy.inspect_fresh_signed_selection_v3(request, &payload, pins, admission)
        },
    )?;
    if policy.readback()? != before {
        return Err("WAKE_SAME_STATE_PROTECTED_POLICY_CHANGED".into());
    }
    Ok(serde_json::json!({
        "state":"WAKE_SIGNED_SELECTION_PREFLIGHT_ONLY",
        "observedAtUtcSeconds":now,
        "requestSha256":request_sha256,
        "installGeneration":payload.install_generation,
        "readOnly":true,
        "serviceStarted":false,
        "ledgerAdmissionPerformed":false,
        "installationAuthorized":false,
        "replayAuthorized":false
    }))
}

// The fixed broker built from 5965face reads the original five receipts and
// refuses overlap with the current package. This pin only ADDS compatibility
// checks. It never supplies a service identity, policy grant or release proof.
const FIRST_BROKER_IMAGE_SHA256: &str =
    "9535a7185341b8683a01a4920eb5c3823f10c9bbcdaaf715e28554692bc46d3c";

fn require_distinct_recorded_fallback(original: &[u8], previous_id: &str) -> Result<()> {
    let doc = crate::runtime::inspect_install_selection(original)?;
    let current = doc["current"]["directory"]
        .as_str()
        .ok_or("WAKE_SAME_STATE_SELECTION_INVALID")?;
    if previous_id.eq_ignore_ascii_case(current) {
        return Err("WAKE_SAME_STATE_LEGACY_PREVIOUS_IMAGE_OVERLAP".into());
    }
    if doc["selection"]["previous"]["pointer"]["directory"].as_str() != Some(previous_id) {
        return Err("WAKE_SAME_STATE_LOCAL_PREDECESSOR_INVALID".into());
    }
    Ok(())
}

fn require_quiet_legacy_inventory(
    inventory: &crate::install_broker_legacy_owner::LegacyOwnerInventoryV1,
) -> Result<()> {
    use crate::install_broker_legacy_owner::LegacyOwnerDispositionV1;
    if inventory.disposition != LegacyOwnerDispositionV1::NoMatchingNamedProcessInSnapshot
        || !inventory.processes.is_empty()
    {
        return Err("WAKE_SAME_STATE_LEGACY_OWNER_UNPROVEN".into());
    }
    Ok(())
}

fn inspect_local_update_request(
    request: &[u8],
    payload: &crate::install_broker_approval::same_state::SameStateRootSelectionApprovalV3,
    policy: &BrokerProtectedPolicyV1,
    inspect_fresh_state: bool,
) -> Result<serde_json::Value> {
    policy.current_process_local_updater()?;
    policy.same_state_resource_v2()?;
    let before = policy.readback()?;
    if payload.policy_sha256 != before.policy_sha256 {
        return Err("WAKE_SAME_STATE_PROTECTED_POLICY_CHANGED".into());
    }
    if payload.reviewer_identity != policy.same_state_reviewer_identity_v2()? {
        return Err("WAKE_SAME_STATE_REVIEWER_MISMATCH".into());
    }
    let request_sha256 = format!("{:x}", Sha256::digest(request));
    if inspect_fresh_state {
        let service = crate::install_broker_preflight::inspect_fixed_broker_with_policy(policy)?;
        let legacy_selection = payload.operation == "SELECT_SAME_STATE_RELEASE"
            && service
                .service_image_sha256
                .eq_ignore_ascii_case(FIRST_BROKER_IMAGE_SHA256);
        if legacy_selection {
            // Include the caller. The Host-named CLI is itself a conflict.
            // The broker still repeats the full exclusive inventory at commit.
            require_quiet_legacy_inventory(
                &crate::install_broker_legacy_owner::inspect_legacy_owner_candidates(),
            )?;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "WAKE_SELECTION_TIME_INVALID")?
            .as_secs();
        crate::install_broker_ledger::with_fixed_fresh_same_state_readback(
            &before.protected_root,
            payload.install_generation,
            &request_sha256,
            now,
            |admission| {
                let outer = serde_json::from_slice(request)
                    .map_err(|_| "WAKE_SAME_STATE_REQUEST_INVALID")?;
                let mut pins = crate::runtime::SameStateReadPinsV3::observe_for_operation(
                    policy,
                    admission,
                    &payload.operation,
                    &outer,
                )?;
                let observed = pins.observed(policy, payload, admission)?;
                let verified =
                    crate::install_broker_approval::same_state::verify_local_user_selection_request_v1(
                        request, &observed,
                    )?;
                pins.revalidate_for_payload(payload)?;
                pins.require_protected_review_intake()?;
                if legacy_selection {
                    require_distinct_recorded_fallback(
                        pins.original_selection(),
                        &payload.rollback_authority.release().manifest.package_id,
                    )?;
                    // Also reproduce the older broker's fixed previous-package
                    // lookup and full intake. Never substitute a newer client's
                    // retained predecessor evidence for missing protected files.
                    drop(pins);
                    let mut fixed =
                        crate::runtime::SameStateReadPinsV3::observe(policy, admission)?;
                    let older = fixed.observed(policy, payload, admission)?;
                    if older != observed {
                        return Err("WAKE_LOCAL_UPDATE_BROKER_VIEW_MISMATCH".into());
                    }
                    fixed.revalidate_for_payload(payload)?;
                    fixed.require_protected_review_intake()?;
                }
                Ok((
                    verified.payload().approval_id.clone(),
                    verified.payload_sha256().into(),
                ))
            },
        )?;
        if crate::install_broker_preflight::inspect_fixed_broker_with_policy(policy)? != service {
            return Err("WAKE_BROKER_SERVICE_CHANGED".into());
        }
    } else {
        crate::runtime::inspect_fixed_local_review_intake(payload)?;
    }
    if policy.readback()? != before {
        return Err("WAKE_SAME_STATE_PROTECTED_POLICY_CHANGED".into());
    }
    let mut result = serde_json::json!({
        "state":"WAKE_LOCAL_REVIEW_INTAKE_VERIFIED_ONLY",
        "operation":payload.operation,
        "requestSha256":request_sha256,
        "installGeneration":payload.install_generation,
        "readOnly":true,
        "serviceStarted":false,
        "ledgerAdmissionPerformed":false,
        "installationAuthorized":false
    });
    if inspect_fresh_state {
        result["state"] = "WAKE_LOCAL_UPDATE_PREFLIGHT_ONLY".into();
        result["freshProtectedGenerationObserved"] = true.into();
        result["replayAuthorized"] = false.into();
    }
    Ok(result)
}

const LOCAL_ATTEMPT_HISTORY_LIMIT: usize = 32;
const LOCAL_ATTEMPT_RECORD_LIMIT: usize = 4096;
const LOCAL_ATTEMPT_FENCED: &str = "WAKE_LOCAL_UPDATE_ATTEMPT_EXISTS_NO_RETRY";

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalAttemptMarker {
    schema_version: u64,
    state: String,
    install_generation: u64,
    request_sha256: String,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalAttemptRefusal {
    schema_version: u64,
    attempt_sha256: String,
    broker_exited_and_stopped: bool,
    broker_reply: String,
}

impl LocalAttemptRefusal {
    fn validates(&self, attempt_bytes: &[u8], request_sha256: &str) -> bool {
        self.schema_version == 1
            && self.broker_exited_and_stopped
            && self.attempt_sha256 == format!("{:x}", Sha256::digest(attempt_bytes))
            && local_intake_refusal_code(self.broker_reply.as_bytes(), request_sha256).is_some()
    }
}

/// Local records can prevent replay but cannot authorize installation. The
/// protected broker still independently verifies review, state and admission.
struct LocalUpdateAttempt {
    root_pins: Vec<OfflineObjectPinV2>,
    history_pins: Vec<(PathBuf, OfflineObjectPinV2)>,
    path: PathBuf,
    record_bytes: Vec<u8>,
    request_sha256: String,
}

impl LocalUpdateAttempt {
    fn for_policy(
        policy: &BrokerProtectedPolicyV1,
        generation: u64,
        request_sha256: &str,
    ) -> Result<Self> {
        let root = policy.same_state_resource_v2()?;
        Self::prepare(
            Path::new(&root.path),
            &root.identity,
            generation,
            request_sha256,
        )
    }

    fn prepare(
        root: &Path,
        expected_identity: &FullFileIdentityV2,
        generation: u64,
        request_sha256: &str,
    ) -> Result<Self> {
        let root_pins = root
            .ancestors()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(OfflineObjectPinV2::same_state_directory)
            .collect::<Result<Vec<_>>>()?;
        if root_pins.last().map(|pin| &pin.identity().full) != Some(expected_identity) {
            return Err("WAKE_SAME_STATE_ROOT_MISMATCH".into());
        }
        let mut history_pins = Vec::new();
        // Keep the original ordinal-zero path so a pre-upgrade attempt still
        // fences the generation. Each successor requires a closed predecessor.
        let stem = format!("broker-local-update-attempt-v1-{generation:020}");
        let path = (0..LOCAL_ATTEMPT_HISTORY_LIMIT)
            .find_map(|ordinal| {
                let path = if ordinal == 0 {
                    root.join(format!("{stem}.json"))
                } else {
                    root.join(format!("{stem}-{ordinal:02}.json"))
                };
                match Self::is_absent(&path) {
                    Ok(true) => Some(Self::require_unused(&path).map(|()| path)),
                    Ok(false) => match Self::retain_refused(
                        &path,
                        generation,
                        request_sha256,
                        &mut history_pins,
                    ) {
                        Ok(()) => None,
                        Err(error) => Some(Err(error)),
                    },
                    Err(error) => Some(Err(error)),
                }
            })
            .ok_or("WAKE_LOCAL_UPDATE_ATTEMPT_HISTORY_LIMIT_NO_SEND")??;
        Ok(Self {
            root_pins,
            history_pins,
            path,
            record_bytes: serde_json::to_vec(&serde_json::json!({
                "schemaVersion":1,
                "state":"SUBMISSION_MAY_HAVE_STARTED",
                "installGeneration":generation,
                "requestSha256":request_sha256
            }))
            .map_err(|_| "WAKE_LOCAL_UPDATE_ATTEMPT_RECORD_FAILED_NO_SEND")?,
            request_sha256: request_sha256.into(),
        })
    }

    fn is_absent(path: &Path) -> Result<bool> {
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Ok(_) => Ok(false),
            Err(_) => Err("WAKE_LOCAL_UPDATE_ATTEMPT_UNREADABLE_NO_SEND".into()),
        }
    }

    fn require_unused(path: &Path) -> Result<()> {
        if !Self::is_absent(path)? || !Self::is_absent(&path.with_extension("refused.json"))? {
            return Err(LOCAL_ATTEMPT_FENCED.into());
        }
        Ok(())
    }

    fn retain_refused(
        path: &Path,
        generation: u64,
        next_request_sha256: &str,
        history_pins: &mut Vec<(PathBuf, OfflineObjectPinV2)>,
    ) -> Result<()> {
        let fenced = |_| LOCAL_ATTEMPT_FENCED.to_string();
        let mut marker = OfflineObjectPinV2::open(path, false).map_err(fenced)?;
        let marker_bytes = marker
            .read_bounded(LOCAL_ATTEMPT_RECORD_LIMIT)
            .map_err(fenced)?;
        let attempt: LocalAttemptMarker =
            serde_json::from_slice(&marker_bytes).map_err(|_| LOCAL_ATTEMPT_FENCED)?;
        if attempt.schema_version != 1
            || attempt.state != "SUBMISSION_MAY_HAVE_STARTED"
            || attempt.install_generation != generation
            || attempt.request_sha256 == next_request_sha256
            || attempt.request_sha256.len() != 64
            || !attempt
                .request_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(LOCAL_ATTEMPT_FENCED.into());
        }
        let refusal_path = path.with_extension("refused.json");
        let mut refusal = OfflineObjectPinV2::open(&refusal_path, false).map_err(fenced)?;
        let refusal_bytes = refusal
            .read_bounded(LOCAL_ATTEMPT_RECORD_LIMIT)
            .map_err(fenced)?;
        let typed: LocalAttemptRefusal =
            serde_json::from_slice(&refusal_bytes).map_err(|_| LOCAL_ATTEMPT_FENCED)?;
        if !typed.validates(&marker_bytes, &attempt.request_sha256) {
            return Err(LOCAL_ATTEMPT_FENCED.into());
        }
        history_pins.push((path.to_path_buf(), marker));
        history_pins.push((refusal_path, refusal));
        Ok(())
    }

    fn revalidate_namespace(&self) -> Result<()> {
        let parent = self.path.parent().ok_or("WAKE_SAME_STATE_ROOT_INVALID")?;
        for (pin, ancestor) in self.root_pins.iter().rev().zip(parent.ancestors()) {
            pin.revalidate_path(ancestor)?;
        }
        for (path, pin) in &self.history_pins {
            pin.revalidate_path(path)?;
        }
        Ok(())
    }

    fn record(&self) -> Result<OfflineObjectPinV2> {
        self.revalidate_namespace()?;
        Self::require_unused(&self.path)?;
        if crate::store::atomic_create_bytes(&self.path, &self.record_bytes).is_err() {
            Self::require_unused(&self.path)?;
            return Err("WAKE_LOCAL_UPDATE_ATTEMPT_RECORD_FAILED_NO_SEND".into());
        }
        let mut marker = OfflineObjectPinV2::open(&self.path, false)
            .map_err(|_| "WAKE_LOCAL_UPDATE_ATTEMPT_READBACK_FAILED_NO_SEND")?;
        if !matches!(
            marker.read_bounded(self.record_bytes.len()),
            Ok(bytes) if bytes == self.record_bytes
        ) {
            return Err("WAKE_LOCAL_UPDATE_ATTEMPT_READBACK_FAILED_NO_SEND".into());
        }
        Ok(marker)
    }

    fn record_refusal(
        &self,
        marker: &OfflineObjectPinV2,
        reply: &[u8],
        exit: LocalBrokerExit,
    ) -> Result<()> {
        let unproven = "WAKE_LOCAL_UPDATE_REFUSAL_UNPROVEN_NO_RETRY";
        if !exit.process_exited
            || !exit.service_stopped
            || local_intake_refusal_code(reply, &self.request_sha256).is_none()
        {
            return Err(unproven.into());
        }
        self.revalidate_namespace()?;
        marker.revalidate_path(&self.path)?;
        let evidence = LocalAttemptRefusal {
            schema_version: 1,
            attempt_sha256: format!("{:x}", Sha256::digest(&self.record_bytes)),
            broker_exited_and_stopped: true,
            broker_reply: std::str::from_utf8(reply).map_err(|_| unproven)?.into(),
        };
        let bytes = serde_json::to_vec(&evidence).map_err(|_| unproven)?;
        if bytes.len() > LOCAL_ATTEMPT_RECORD_LIMIT {
            return Err(unproven.into());
        }
        crate::store::atomic_create_bytes(&self.path.with_extension("refused.json"), &bytes)
    }
}

#[derive(Clone, Copy)]
struct FreshLocalBroker {
    pid: u32,
    earliest_creation: u64,
    latest_creation: u64,
}

impl FreshLocalBroker {
    fn from_start(receipt: &serde_json::Value, earliest: u64, latest: u64) -> Result<Self> {
        let pid = receipt["processId"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|pid| *pid > 0);
        if receipt["status"] != "SCM_RUNNING_ONLY"
            || receipt["authorization"] != "LOCAL_USER_POLICY"
            || receipt["serviceStarted"] != true
            || earliest == 0
            || latest < earliest
        {
            return Err("WAKE_LOCAL_UPDATE_FRESH_BROKER_UNPROVEN_NO_SEND".into());
        }
        Ok(Self {
            pid: pid.ok_or("WAKE_LOCAL_UPDATE_FRESH_BROKER_UNPROVEN_NO_SEND")?,
            earliest_creation: earliest,
            latest_creation: latest,
        })
    }

    fn matches(self, pid: u32, creation: u64) -> bool {
        pid == self.pid && (self.earliest_creation..=self.latest_creation).contains(&creation)
    }
}

fn current_filetime() -> u64 {
    let mut time = FileTime::default();
    unsafe { GetSystemTimeAsFileTime(&mut time) };
    time.as_u64()
}

/// Starting the fixed broker does not grant install authority. Require both
/// prospective proof and a fresh SCM owner before recording the only attempt.
pub fn update_fixed_broker_local_once(request: &[u8]) -> Result<serde_json::Value> {
    let payload = decode_local_user_request(request)?;
    let policy = load_fixed_broker_policy_read_only()?;
    policy.current_process_local_updater()?;
    let request_sha256 = format!("{:x}", Sha256::digest(request));
    let attempt = match LocalUpdateAttempt::for_policy(
        &policy,
        payload.install_generation,
        &request_sha256,
    ) {
        Ok(attempt) => attempt,
        Err(error) if error == LOCAL_ATTEMPT_FENCED => {
            // A later invocation has no original process handle. Only the
            // protected terminal transaction may be reported, never its exit
            // or the present runtime selection. All other fences stay sticky.
            let observe = || -> Result<_> {
                let before = policy.readback()?;
                if before.policy_sha256 != payload.policy_sha256 {
                    return Err(LOCAL_ATTEMPT_FENCED.into());
                }
                let recorded = crate::install_broker_ledger::inspect_fixed_same_state_result(
                    payload.install_generation,
                    &request_sha256,
                )?;
                if policy.readback()? != before {
                    return Err(LOCAL_ATTEMPT_FENCED.into());
                }
                let payload = serde_json::to_value(&payload)
                    .map_err(|_| "WAKE_SAME_STATE_REQUEST_INVALID")?;
                retained_local_update_result(recorded, &payload, &request_sha256)
                    .ok_or_else(|| LOCAL_ATTEMPT_FENCED.into())
            };
            return observe().map_err(|_| error);
        }
        Err(error) => return Err(error),
    };
    inspect_local_update_request(request, &payload, &policy, true)?;
    let earliest = current_filetime();
    let started = crate::install_broker_lifecycle::start_fixed_broker_for_local_update()?;
    let fresh = FreshLocalBroker::from_start(&started, earliest, current_filetime())?;
    connect_at(&policy, FIXED_BROKER_PIPE_NAME, true, Some(fresh))?
        .submit_local_user_selection(request, Some(attempt))
}

/// Attach only after checking that the local request's generation has no
/// prior attempt. A refused submission must not consume a running broker's
/// single request connection merely to discover its local fence.
pub fn submit_fixed_local_update_on_running_broker(
    policy: &BrokerProtectedPolicyV1,
    request: &[u8],
) -> Result<serde_json::Value> {
    let payload = decode_local_user_request(request)?;
    policy.current_process_local_updater()?;
    let request_sha256 = format!("{:x}", Sha256::digest(request));
    let attempt =
        LocalUpdateAttempt::for_policy(policy, payload.install_generation, &request_sha256)?;
    connect_fixed_broker_for_local_update(policy)?
        .submit_local_user_selection(request, Some(attempt))
}

pub(crate) fn same_state_complete_reply_matches(
    value: &serde_json::Value,
    payload: &serde_json::Value,
    envelope_sha256: &str,
) -> bool {
    const KEYS: &[&str] = &[
        "schemaVersion",
        "operation",
        "approvalId",
        "installGeneration",
        "phase",
        "signedEnvelopeSha256",
        "selectedSha256",
        "completeRecordSha256",
        "runtimeState",
        "browserOrWakeStarted",
        "liveAcceptanceVerified",
    ];
    let hash = |v: &serde_json::Value| {
        v.as_str().is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    };
    let rollback = payload["operation"] == "ROLLBACK_SAME_STATE_RELEASE";
    let failed_images_valid = !rollback
        || value["failedCurrentImages"]
            .as_array()
            .is_some_and(|images| {
                images.len() == 2
                    && images
                        .iter()
                        .zip(["CatDeskWakeHost.exe", "CatDeskBinagotchy.exe"])
                        .all(|(image, name)| {
                            image.as_object().is_some_and(|o| {
                                o.len() == 4
                                    && o.keys().all(|k| {
                                        ["name", "actualSha256", "byteLength", "identity"].contains(&k.as_str())
                                    })
                            }) && image["name"] == name
                                && ((image["actualSha256"].is_null()
                                    && image["byteLength"].is_null()
                                    && image["identity"].is_null())
                                    || (hash(&image["actualSha256"])
                                        && image["byteLength"].as_u64().is_some_and(|n| n <= 80*1024*1024)
                                        && serde_json::from_value::<
                                            crate::install_broker_offline_v2::FullFileIdentityV2,
                                        >(
                                            image["identity"].clone()
                                        )
                                        .is_ok_and(|id| id.volume_serial != 0
                                            && Some(id.volume_serial) == payload["stateSnapshot"]["root"]["volumeSerial"].as_u64()
                                            && id.file_id_hex.len()==32 && id.file_id_hex != "0".repeat(32)
                                            && id.file_id_hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))))
                        })
            });
    payload["approvalId"]
        .as_str()
        .is_some_and(crate::protocol::valid_id)
        && payload["installGeneration"].as_u64().is_some_and(|n| n > 0)
        && envelope_sha256.len() == 64
        && envelope_sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && value.as_object().is_some_and(|o| {
            o.len() == KEYS.len() + usize::from(rollback)
                && o.keys()
                    .all(|k| KEYS.contains(&k.as_str()) || (rollback && k == "failedCurrentImages"))
        })
        && failed_images_valid
        && value["schemaVersion"] == 3
        && matches!(
            payload["operation"].as_str(),
            Some("SELECT_SAME_STATE_RELEASE" | "ROLLBACK_SAME_STATE_RELEASE")
        )
        && value["operation"] == payload["operation"]
        && value["phase"] == "COMPLETE"
        && value["approvalId"] == payload["approvalId"]
        && value["installGeneration"] == payload["installGeneration"]
        && value["signedEnvelopeSha256"] == envelope_sha256
        && hash(&value["selectedSha256"])
        && value["selectedSha256"] == payload["plannedSelectionSha256"]
        && hash(&value["completeRecordSha256"])
        && value["runtimeState"] == "STOPPED"
        && value["browserOrWakeStarted"] == false
        && value["liveAcceptanceVerified"] == false
}

pub(crate) fn local_user_complete_reply_matches(
    value: &serde_json::Value,
    payload: &serde_json::Value,
    request_sha256: &str,
) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    if fields.contains_key("signedEnvelopeSha256")
        || value["authorization"] != "LOCAL_USER_POLICY"
        || value["requestSha256"] != request_sha256
    {
        return false;
    }
    // Only translate the closed mode-specific commitment fields. The unchanged
    // matcher retains exact COMPLETE, STOPPED, selected bytes and rollback
    // diagnostic checks, including rejection of every other unknown member.
    let mut common = fields.clone();
    common.remove("authorization");
    common.remove("requestSha256");
    common.insert("signedEnvelopeSha256".into(), request_sha256.into());
    same_state_complete_reply_matches(&serde_json::Value::Object(common), payload, request_sha256)
}

/// Connect only to the compiled local pipe. No request data is sent here.
/// Failure to inspect another-account SYSTEM token (including lack of
/// SeDebugPrivilege) is a denial; this code never enables a privilege.
pub fn connect_fixed_broker_for_approval(
    policy: &BrokerProtectedPolicyV1,
) -> Result<FixedBrokerApprovalClient<'_>> {
    connect_at(policy, FIXED_BROKER_PIPE_NAME, false, None)
}

/// An enrolled local update may arrive before a just-started service has
/// created its pipe. Only a missing pipe is polled, before any connection.
pub fn connect_fixed_broker_for_local_update(
    policy: &BrokerProtectedPolicyV1,
) -> Result<FixedBrokerApprovalClient<'_>> {
    policy.current_process_local_updater()?;
    connect_at(policy, FIXED_BROKER_PIPE_NAME, true, None)
}

fn try_open_client_pipe(pipe_name: &str) -> std::io::Result<OwnedHandle> {
    let raw = unsafe {
        CreateFileW(
            wide(pipe_name).as_ptr(),
            PIPE_CLIENT_ACCESS,
            0,
            ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IMPERSONATION,
            ptr::null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn open_client_pipe(pipe_name: &str) -> Result<OwnedHandle> {
    try_open_client_pipe(pipe_name).map_err(|_| "WAKE_BROKER_CLIENT_PIPE_UNAVAILABLE".into())
}

fn wait_for_local_update_pipe(
    pipe_name: &str,
    timeout: Duration,
    mut check_service: impl FnMut() -> Result<()>,
) -> Result<OwnedHandle> {
    let deadline = Instant::now() + timeout;
    loop {
        check_service()?;
        match try_open_client_pipe(pipe_name) {
            Ok(pipe) => {
                check_service()?;
                return Ok(pipe);
            }
            Err(error) if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err("WAKE_BROKER_CLIENT_LOCAL_PIPE_NOT_READY_NO_REQUEST".into());
                }
                std::thread::sleep(remaining.min(LOCAL_PIPE_POLL_INTERVAL));
                if Instant::now() >= deadline {
                    return Err("WAKE_BROKER_CLIENT_LOCAL_PIPE_NOT_READY_NO_REQUEST".into());
                }
            }
            Err(_) => return Err("WAKE_BROKER_CLIENT_PIPE_UNAVAILABLE".into()),
        }
    }
}

fn connect_at<'a>(
    policy: &'a BrokerProtectedPolicyV1,
    pipe_name: &str,
    wait_for_local_pipe: bool,
    fresh: Option<FreshLocalBroker>,
) -> Result<FixedBrokerApprovalClient<'a>> {
    let (service_sid, operator_sid) = policy.checked_endpoint_sids()?;
    let expected_pipe = expected_pipe_sddl(service_sid, operator_sid)?;
    let service_sid_bytes = service_sid_bytes(service_sid)?;
    let snapshot = inspect_fixed_broker_read_only()?;
    let service = fixed_service()?;
    let (pipe, expected_local_pid) = if wait_for_local_pipe {
        let expected_pid = match fresh {
            Some(owner) => owner.pid,
            None => service_status(&service)?.process_id,
        };
        let pipe = wait_for_local_update_pipe(pipe_name, LOCAL_PIPE_START_WAIT, || {
            // Readiness only. The live process and pipe are still attested
            // below before this connection can become a submission client.
            if !service_matches(&service_status(&service)?, expected_pid) {
                return Err("WAKE_BROKER_CLIENT_SERVICE_MISMATCH".into());
            }
            Ok(())
        })?;
        (pipe, Some(expected_pid))
    } else {
        (open_client_pipe(pipe_name)?, None)
    };
    // The connected object, not the pipe name or the readiness observation,
    // supplies the peer facts. Nothing has been written to this pipe.
    let pipe_sddl = exact_pipe_security(&pipe, &expected_pipe)?;
    let server_pid = connected_server(&pipe)?;
    if expected_local_pid.is_some_and(|pid| pid != server_pid)
        || !service_matches(&service_status(&service)?, server_pid)
    {
        return Err("WAKE_BROKER_CLIENT_SERVICE_MISMATCH".into());
    }
    let (process, process_creation) = pinned_process(server_pid)?;
    if fresh.is_some_and(|owner| !owner.matches(server_pid, process_creation)) {
        return Err("WAKE_LOCAL_UPDATE_FRESH_BROKER_UNPROVEN_NO_SEND".into());
    }
    exact_process_image_path(&process)?;
    exact_process_token(&process, &service_sid_bytes)?;
    let mut image = open_fixed_image()?;
    let (image_info, image_sha256) = read_pinned_image(&mut image)?;
    if snapshot.service_image != image_info.identity()
        || snapshot.service_image_sha256 != image_sha256
        || !service_matches(&service_status(&service)?, server_pid)
    {
        return Err("WAKE_BROKER_CLIENT_IMAGE_MISMATCH".into());
    }
    let mut client = FixedBrokerApprovalClient {
        policy,
        pipe,
        service,
        process,
        image,
        server_pid,
        process_creation,
        image_info,
        image_sha256,
        service_sid_bytes,
        pipe_sddl,
    };
    client.revalidate()?;
    Ok(client)
}

fn write_one_message(pipe: &OwnedHandle, approval: &[u8]) -> Result<()> {
    let event = owned(
        unsafe { CreateEventW(ptr::null_mut(), 1, 0, ptr::null()) },
        "WAKE_BROKER_CLIENT_WRITE_EVENT_FAILED",
    )?;
    let mut overlapped = Overlapped {
        event: event.as_raw_handle(),
        ..Overlapped::default()
    };
    let started = unsafe {
        WriteFile(
            pipe.as_raw_handle(),
            approval.as_ptr().cast(),
            approval.len() as u32,
            ptr::null_mut(),
            (&mut overlapped as *mut Overlapped).cast(),
        )
    };
    if started == 0 {
        if unsafe { GetLastError() } != ERROR_IO_PENDING {
            return Err("WAKE_BROKER_CLIENT_WRITE_FAILED".into());
        }
        match unsafe { WaitForSingleObject(event.as_raw_handle(), WRITE_TIMEOUT_MS) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => {
                unsafe { CancelIoEx(pipe.as_raw_handle(), &mut overlapped) };
                // OVERLAPPED and approval must outlive kernel I/O. A second
                // bounded wait preserves memory safety; a broken kernel/driver
                // leaves no safe in-process recovery, so fail closed by exit.
                if unsafe { WaitForSingleObject(event.as_raw_handle(), WRITE_TIMEOUT_MS) }
                    != WAIT_OBJECT_0
                {
                    std::process::abort();
                }
                let mut ignored = 0;
                unsafe {
                    GetOverlappedResult(pipe.as_raw_handle(), &mut overlapped, &mut ignored, 0)
                };
                return Err("WAKE_BROKER_CLIENT_WRITE_TIMEOUT_INDETERMINATE".into());
            }
            _ => {
                unsafe { CancelIoEx(pipe.as_raw_handle(), &mut overlapped) };
                if unsafe { WaitForSingleObject(event.as_raw_handle(), WRITE_TIMEOUT_MS) }
                    != WAIT_OBJECT_0
                {
                    std::process::abort();
                }
                return Err("WAKE_BROKER_CLIENT_WRITE_WAIT_FAILED".into());
            }
        }
    }
    let mut written = 0;
    if unsafe { GetOverlappedResult(pipe.as_raw_handle(), &mut overlapped, &mut written, 0) } == 0
        || written as usize != approval.len()
    {
        return Err("WAKE_BROKER_CLIENT_WRITE_INDETERMINATE".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_broker_selection_requires_the_exact_distinct_recorded_previous() {
        let hash = "e".repeat(64);
        let pointer = |id: &str| {
            serde_json::json!({
                "schemaVersion":1,"directory":id,"hostSha256":hash,
                "binagotchySha256":hash,"adapterSha256":hash,"wakeBridgeSha256":hash
            })
        };
        let mut current = pointer("current");
        let accepts = |doc: &serde_json::Value, id| {
            require_distinct_recorded_fallback(&serde_json::to_vec(doc).unwrap(), id)
        };
        assert!(accepts(&current, "previous").is_err());
        current["selection"] = serde_json::json!({
            "schemaVersion":2,"generation":1,
            "current":{"pointer":pointer("current"),"qualificationSha256":hash},
            "previous":{"pointer":pointer("previous"),"qualificationSha256":hash}
        });
        accepts(&current, "previous").unwrap();
        assert!(accepts(&current, "unrelated").is_err());
        for id in ["current", "CURRENT"] {
            assert_eq!(
                accepts(&current, id).unwrap_err(),
                "WAKE_SAME_STATE_LEGACY_PREVIOUS_IMAGE_OVERLAP"
            );
        }
        current["selection"]["previous"] = serde_json::Value::Null;
        assert!(accepts(&current, "previous").is_err());
    }

    #[test]
    fn first_broker_inventory_must_be_proven_empty_before_start() {
        use crate::install_broker_legacy_owner::{
            LegacyOwnerDispositionV1::*, LegacyOwnerInventoryV1,
        };
        let mut snapshot = LegacyOwnerInventoryV1 {
            schema_version: 1,
            disposition: NoMatchingNamedProcessInSnapshot,
            reason: "fixture",
            processes: vec![],
            roots: vec![],
        };
        require_quiet_legacy_inventory(&snapshot).unwrap();
        for state in [Ambiguous, UnprovenLegacyOwner] {
            snapshot.disposition = state;
            assert_eq!(
                require_quiet_legacy_inventory(&snapshot).unwrap_err(),
                "WAKE_SAME_STATE_LEGACY_OWNER_UNPROVEN"
            );
        }
    }

    fn local_update_fixture_root(label: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("catdesk-wake-{label}-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        root
    }

    #[test]
    fn local_update_attempt_survives_closed_handles_and_fences_the_generation() {
        let root = local_update_fixture_root("attempt-fence");
        let root_pin = OfflineObjectPinV2::same_state_directory(&root).unwrap();
        let identity = &root_pin.identity().full;
        let request = "a".repeat(64);
        let attempt = LocalUpdateAttempt::prepare(&root, identity, 3, &request).unwrap();
        assert!(!attempt.path.exists());
        let marker = attempt.record().unwrap();
        assert!(std::fs::remove_file(&attempt.path).is_err());
        drop(marker);
        let raw = std::fs::read(&attempt.path).unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(parsed["requestSha256"], request);
        assert_eq!(parsed["installGeneration"], 3);
        assert_eq!(parsed["state"], "SUBMISSION_MAY_HAVE_STARTED");
        assert!(matches!(
            LocalUpdateAttempt::prepare(&root, identity, 3, &"b".repeat(64)),
            Err(code) if code == "WAKE_LOCAL_UPDATE_ATTEMPT_EXISTS_NO_RETRY"
        ));
        let another = LocalUpdateAttempt::prepare(&root, identity, 4, &request).unwrap();
        std::fs::write(&another.path, b"{").unwrap();
        assert!(matches!(
            another.record(),
            Err(code) if code == "WAKE_LOCAL_UPDATE_ATTEMPT_EXISTS_NO_RETRY"
        ));
        assert_eq!(std::fs::read(&attempt.path).unwrap(), raw);
        assert_eq!(std::fs::read(&another.path).unwrap(), b"{");
        let paths = [attempt.path.clone(), another.path.clone()];
        drop((attempt, another, root_pin));
        for path in paths {
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn local_update_attempt_checks_root_and_publishes_at_most_once() {
        let root = local_update_fixture_root("attempt-race");
        let root_pin = OfflineObjectPinV2::same_state_directory(&root).unwrap();
        let identity = &root_pin.identity().full;
        let mut foreign = identity.clone();
        foreign.volume_serial ^= 1;
        assert!(matches!(
            LocalUpdateAttempt::prepare(&root, &foreign, 7, &"a".repeat(64)),
            Err(code) if code == "WAKE_SAME_STATE_ROOT_MISMATCH"
        ));
        let first = LocalUpdateAttempt::prepare(&root, identity, 7, &"a".repeat(64)).unwrap();
        let second = LocalUpdateAttempt::prepare(&root, identity, 7, &"b".repeat(64)).unwrap();
        let path = first.path.clone();
        let race = std::sync::Barrier::new(2);
        let successes = std::thread::scope(|scope| {
            let workers = [&first, &second].map(|attempt| {
                let race = &race;
                scope.spawn(move || {
                    race.wait();
                    attempt.record().is_ok()
                })
            });
            workers.map(|worker| worker.join().unwrap())
        });
        assert_eq!(successes.into_iter().filter(|success| *success).count(), 1);
        let expected = if successes[0] { &first } else { &second };
        assert_eq!(std::fs::read(&path).unwrap(), expected.record_bytes);
        assert!(crate::store::atomic_create_bytes(&path, b"other").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), expected.record_bytes);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        drop((first, second, root_pin));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn terminal_refusal_preserves_the_old_request_and_unblocks_a_new_digest() {
        let root = local_update_fixture_root("attempt-confirmed-refusal");
        let root_pin = OfflineObjectPinV2::same_state_directory(&root).unwrap();
        let identity = &root_pin.identity().full;
        let request = "a".repeat(64);
        let new_request = "b".repeat(64);
        let attempt = LocalUpdateAttempt::prepare(&root, identity, 3, &request).unwrap();
        let marker = attempt.record().unwrap();
        let raw = std::fs::read(&attempt.path).unwrap();
        let refused = |digest| {
            serde_json::to_vec(
                &same_state_intake_refusal_reply(
                    Some(IntakeRefusalAuthority::LocalUser),
                    digest,
                    "WAKE_SAME_STATE_REVIEW_INTAKE_UNAVAILABLE",
                )
                .unwrap(),
            )
            .unwrap()
        };
        let exact_reply = refused(&request);
        let wrong_digest = refused(&new_request);
        let finished = LocalBrokerExit {
            process_exited: true,
            service_stopped: true,
        };
        let refusal_path = attempt.path.with_extension("refused.json");
        for (reply, exit) in [
            (&wrong_digest, finished),
            (
                &exact_reply,
                LocalBrokerExit {
                    process_exited: false,
                    ..finished
                },
            ),
            (
                &exact_reply,
                LocalBrokerExit {
                    service_stopped: false,
                    ..finished
                },
            ),
        ] {
            assert!(attempt.record_refusal(&marker, reply, exit).is_err());
            assert!(!refusal_path.exists());
            assert!(matches!(
                LocalUpdateAttempt::prepare(&root, identity, 3, &new_request),
                Err(code) if code == LOCAL_ATTEMPT_FENCED
            ));
        }
        attempt
            .record_refusal(&marker, &exact_reply, finished)
            .unwrap();
        assert!(
            attempt
                .record_refusal(&marker, &exact_reply, finished)
                .is_err()
        );
        assert_eq!(std::fs::read(&attempt.path).unwrap(), raw);
        assert!(matches!(
            LocalUpdateAttempt::prepare(&root, identity, 3, &request),
            Err(code) if code == LOCAL_ATTEMPT_FENCED
        ));
        let next = LocalUpdateAttempt::prepare(&root, identity, 3, &new_request).unwrap();
        assert_ne!(next.path, attempt.path);
        assert!(std::fs::remove_file(&refusal_path).is_err());
        let next_marker = next.record().unwrap();
        assert!(matches!(
            LocalUpdateAttempt::prepare(&root, identity, 3, &"c".repeat(64)),
            Err(code) if code == LOCAL_ATTEMPT_FENCED
        ));
        let paths = [attempt.path.clone(), refusal_path, next.path.clone()];
        drop((next_marker, marker, next, attempt, root_pin));
        for path in paths {
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn refused_proof_requires_the_exact_attempt_and_no_orphan_record() {
        let root = local_update_fixture_root("attempt-tampered-refusal");
        let root_pin = OfflineObjectPinV2::same_state_directory(&root).unwrap();
        let identity = &root_pin.identity().full;
        let request = "a".repeat(64);
        let new_request = "b".repeat(64);
        let attempt = LocalUpdateAttempt::prepare(&root, identity, 3, &request).unwrap();
        let refusal_path = attempt.path.with_extension("refused.json");
        std::fs::write(&refusal_path, b"{}").unwrap();
        assert!(attempt.record().is_err());
        assert!(matches!(
            LocalUpdateAttempt::prepare(&root, identity, 3, &new_request),
            Err(code) if code == LOCAL_ATTEMPT_FENCED
        ));
        std::fs::remove_file(&refusal_path).unwrap();
        let marker = attempt.record().unwrap();
        let reply = same_state_intake_refusal_reply(
            Some(IntakeRefusalAuthority::LocalUser),
            &request,
            "WAKE_SAME_STATE_REVIEW_INTAKE_UNTRUSTED",
        )
        .unwrap();
        attempt
            .record_refusal(
                &marker,
                &serde_json::to_vec(&reply).unwrap(),
                LocalBrokerExit {
                    process_exited: true,
                    service_stopped: true,
                },
            )
            .unwrap();
        let mut proof: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&refusal_path).unwrap()).unwrap();
        proof["attemptSha256"] = "d".repeat(64).into();
        std::fs::write(&refusal_path, serde_json::to_vec(&proof).unwrap()).unwrap();
        assert!(matches!(
            LocalUpdateAttempt::prepare(&root, identity, 3, &new_request),
            Err(code) if code == LOCAL_ATTEMPT_FENCED
        ));
        let marker_path = attempt.path.clone();
        drop((marker, attempt, root_pin));
        std::fs::remove_file(marker_path).unwrap();
        std::fs::remove_file(refusal_path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn fresh_local_broker_does_not_adopt_existing_or_reused_pid() {
        let mut receipt = serde_json::json!({
            "status":"SCM_RUNNING_ONLY","authorization":"LOCAL_USER_POLICY",
            "serviceStarted":true,"processId":8
        });
        let owner = FreshLocalBroker::from_start(&receipt, 15, 20).unwrap();
        assert!(owner.matches(8, 17));
        assert!(!owner.matches(8, 14));
        assert!(!owner.matches(8, 21));
        assert!(!owner.matches(9, 17));
        assert!(FreshLocalBroker::from_start(&receipt, 20, 15).is_err());
        receipt["serviceStarted"] = false.into();
        assert!(FreshLocalBroker::from_start(&receipt, 15, 20).is_err());
    }

    #[test]
    fn same_state_reply_requires_exact_request_and_complete_stopped_readback() {
        let payload = serde_json::json!({"operation":"SELECT_SAME_STATE_RELEASE","approvalId":"approval-one", "installGeneration":1,
            "plannedSelectionSha256":"a".repeat(64)});
        let result = serde_json::json!({"schemaVersion":3,"operation":"SELECT_SAME_STATE_RELEASE",
            "approvalId":"approval-one","installGeneration":1,"phase":"COMPLETE",
            "signedEnvelopeSha256":"b".repeat(64),"selectedSha256":"a".repeat(64),
            "completeRecordSha256":"c".repeat(64),"runtimeState":"STOPPED",
            "browserOrWakeStarted":false,"liveAcceptanceVerified":false});
        assert!(same_state_complete_reply_matches(
            &result,
            &payload,
            &"b".repeat(64)
        ));
        for (key, bad) in [
            ("phase", serde_json::json!("POINTER_SWITCHED")),
            ("selectedSha256", serde_json::json!("d".repeat(64))),
            ("approvalId", serde_json::json!("other")),
            ("installGeneration", serde_json::json!(2)),
            ("runtimeState", serde_json::json!("RUNNING")),
            ("liveAcceptanceVerified", serde_json::json!(true)),
            ("privateBody", serde_json::json!("not permitted")),
        ] {
            let mut changed = result.clone();
            changed[key] = bad;
            assert!(
                !same_state_complete_reply_matches(&changed, &payload, &"b".repeat(64)),
                "{key}"
            );
        }
        assert!(!same_state_complete_reply_matches(
            &result,
            &payload,
            &"d".repeat(64)
        ));
    }

    #[test]
    fn same_state_rollback_reply_never_substitutes_select_or_unknown_diagnostics() {
        let payload = serde_json::json!({"operation":"ROLLBACK_SAME_STATE_RELEASE","approvalId":"rollback-one",
            "installGeneration":2,"plannedSelectionSha256":"a".repeat(64),"stateSnapshot":{"root":{"volumeSerial":1}}});
        let result = serde_json::json!({"schemaVersion":3,"operation":"ROLLBACK_SAME_STATE_RELEASE",
            "approvalId":"rollback-one","installGeneration":2,"phase":"COMPLETE",
            "signedEnvelopeSha256":"b".repeat(64),"selectedSha256":"a".repeat(64),
            "completeRecordSha256":"c".repeat(64),"runtimeState":"STOPPED",
            "browserOrWakeStarted":false,"liveAcceptanceVerified":false,
            "failedCurrentImages":[{"name":"CatDeskWakeHost.exe","actualSha256":null,"byteLength":null,"identity":null},
                {"name":"CatDeskBinagotchy.exe","actualSha256":null,"byteLength":null,"identity":null}]});
        assert!(same_state_complete_reply_matches(
            &result,
            &payload,
            &"b".repeat(64)
        ));
        let mut present = result.clone();
        present["failedCurrentImages"][0] = serde_json::json!({"name":"CatDeskWakeHost.exe",
            "actualSha256":"d".repeat(64),"byteLength":12,"identity":{"volumeSerial":1,"fileIdHex":"1".repeat(32)}});
        assert!(same_state_complete_reply_matches(
            &present,
            &payload,
            &"b".repeat(64)
        ));
        for identity in [
            serde_json::json!({"volumeSerial":0,"fileIdHex":"1".repeat(32)}),
            serde_json::json!({"volumeSerial":2,"fileIdHex":"1".repeat(32)}),
            serde_json::json!({"volumeSerial":1,"fileIdHex":"0".repeat(32)}),
            serde_json::json!({"volumeSerial":1,"fileIdHex":"G".repeat(32)}),
        ] {
            let mut changed = present.clone();
            changed["failedCurrentImages"][0]["identity"] = identity;
            assert!(!same_state_complete_reply_matches(
                &changed,
                &payload,
                &"b".repeat(64)
            ));
        }
        for (key, value) in [
            ("operation", serde_json::json!("SELECT_SAME_STATE_RELEASE")),
            ("failedCurrentImages", serde_json::json!([])),
            ("runtimeState", serde_json::json!("RUNNING")),
        ] {
            let mut changed = result.clone();
            changed[key] = value;
            assert!(!same_state_complete_reply_matches(
                &changed,
                &payload,
                &"b".repeat(64)
            ));
        }
        let mut changed = result.clone();
        changed
            .as_object_mut()
            .unwrap()
            .remove("failedCurrentImages");
        assert!(!same_state_complete_reply_matches(
            &changed,
            &payload,
            &"b".repeat(64)
        ));
        let mut changed = result;
        changed["failedCurrentImages"][0]["privateBody"] = serde_json::json!("refused");
        assert!(!same_state_complete_reply_matches(
            &changed,
            &payload,
            &"b".repeat(64)
        ));
    }

    #[test]
    fn local_intake_refusal_requires_fresh_request_and_exact_closed_reply() {
        let hash = "a".repeat(64);
        let code = "WAKE_SAME_STATE_REVIEW_INTAKE_UNTRUSTED";
        let local = Some(IntakeRefusalAuthority::LocalUser);
        assert!(same_state_intake_refusal_reply(None, &hash, code).is_none());
        assert!(same_state_intake_refusal_reply(local, &hash, "private fixture data").is_none());
        let reply = same_state_intake_refusal_reply(local, &hash, code).unwrap();
        let wire = serde_json::to_string(&reply).unwrap();
        assert_eq!(
            local_intake_refusal_code(wire.as_bytes(), &hash),
            Some(code)
        );
        assert_eq!(
            local_intake_refusal_code(wire.as_bytes(), &"b".repeat(64)),
            None
        );
        let duplicate = wire.replacen(
            r#""schemaVersion":3"#,
            r#""schemaVersion":3,"schemaVersion":3"#,
            1,
        );
        assert_ne!(duplicate, wire);
        assert_eq!(local_intake_refusal_code(duplicate.as_bytes(), &hash), None);
        for (field, value) in [
            ("extra", serde_json::json!(true)),
            ("phase", serde_json::json!("COMPLETE")),
            ("authorization", serde_json::json!("SIGNED")),
            ("errorCode", serde_json::json!("private fixture data")),
        ] {
            let mut changed = reply.clone();
            changed[field] = value;
            let bytes = serde_json::to_vec(&changed).unwrap();
            assert_eq!(local_intake_refusal_code(&bytes, &hash), None, "{field}");
        }
    }

    #[test]
    fn same_state_resource_refusal_is_bound_and_never_completion_or_replay() {
        let hash = "a".repeat(64);
        for code in [
            "HOST_INSTALL_ACCESS_DENIED",
            "HOST_INSTALL_ALREADY_RUNNING",
            "HOST_INSTALL_LEASE_UNAVAILABLE",
        ] {
            for authority in [
                IntakeRefusalAuthority::Signed,
                IntakeRefusalAuthority::LocalUser,
            ] {
                assert!(same_state_intake_refusal_reply(None, &hash, code).is_none());
                let reply = same_state_intake_refusal_reply(Some(authority), &hash, code).unwrap();
                assert_eq!(reply["phase"], "REFUSED_BEFORE_INTENT");
                assert!(reply.get("replayAuthorized").is_none());
                let wire = serde_json::to_vec(&reply).unwrap();
                assert_eq!(
                    same_state_intake_refusal_code(&wire, &hash, authority),
                    Some(code)
                );
                assert_eq!(
                    same_state_intake_refusal_code(&wire, &"b".repeat(64), authority),
                    None
                );
                let mut later = reply.clone();
                later["phase"] = "COMPLETE".into();
                assert_eq!(
                    same_state_intake_refusal_code(
                        &serde_json::to_vec(&later).unwrap(),
                        &hash,
                        authority
                    ),
                    None
                );
                later = reply.clone();
                later["replayAuthorized"] = true.into();
                assert_eq!(
                    same_state_intake_refusal_code(
                        &serde_json::to_vec(&later).unwrap(),
                        &hash,
                        authority
                    ),
                    None
                );
            }
        }
        assert!(
            same_state_intake_refusal_reply(
                Some(IntakeRefusalAuthority::Signed),
                &hash,
                "private filesystem exception"
            )
            .is_none()
        );
    }

    #[test]
    fn signed_intake_refusal_requires_exact_request_mode_and_phase() {
        let hash = "a".repeat(64);
        let code = "WAKE_SAME_STATE_CANDIDATE_INTAKE_UNAVAILABLE";
        let signed = IntakeRefusalAuthority::Signed;
        let reply = same_state_intake_refusal_reply(Some(signed), &hash, code).unwrap();
        let wire = serde_json::to_vec(&reply).unwrap();
        assert_eq!(
            same_state_intake_refusal_code(&wire, &hash, signed),
            Some(code)
        );
        assert_eq!(local_intake_refusal_code(&wire, &hash), None);
        assert_eq!(
            same_state_intake_refusal_code(&wire, &"b".repeat(64), signed),
            None
        );
        for (field, value) in [
            ("authorization", serde_json::json!("LOCAL_USER_POLICY")),
            ("phase", serde_json::json!("INCOMPLETE_NO_RETRY")),
            ("errorCode", serde_json::json!("unreviewed internal error")),
            ("replayAuthorized", serde_json::json!(true)),
        ] {
            let mut changed = reply.clone();
            changed[field] = value;
            let raw = serde_json::to_vec(&changed).unwrap();
            assert_eq!(same_state_intake_refusal_code(&raw, &hash, signed), None);
        }
    }

    #[test]
    fn local_user_reply_requires_exact_mode_request_and_complete_stopped_readback() {
        let payload = serde_json::json!({"operation":"SELECT_SAME_STATE_RELEASE",
            "approvalId":"local-one","installGeneration":1,"plannedSelectionSha256":"a".repeat(64)});
        let result = serde_json::json!({"schemaVersion":3,"operation":"SELECT_SAME_STATE_RELEASE",
            "approvalId":"local-one","installGeneration":1,"phase":"COMPLETE",
            "authorization":"LOCAL_USER_POLICY","requestSha256":"b".repeat(64),
            "selectedSha256":"a".repeat(64),"completeRecordSha256":"c".repeat(64),
            "runtimeState":"STOPPED","browserOrWakeStarted":false,"liveAcceptanceVerified":false});
        assert!(local_user_complete_reply_matches(
            &result,
            &payload,
            &"b".repeat(64)
        ));
        assert!(!same_state_complete_reply_matches(
            &result,
            &payload,
            &"b".repeat(64)
        ));
        for (key, bad) in [
            ("authorization", serde_json::json!("SIGNED_APPROVAL")),
            ("requestSha256", serde_json::json!("d".repeat(64))),
            ("signedEnvelopeSha256", serde_json::json!("b".repeat(64))),
            ("phase", serde_json::json!("POINTER_SWITCHED")),
            ("selectedSha256", serde_json::json!("d".repeat(64))),
            ("installGeneration", serde_json::json!(2)),
            ("approvalId", serde_json::json!("other")),
            (
                "operation",
                serde_json::json!("ROLLBACK_SAME_STATE_RELEASE"),
            ),
            ("runtimeState", serde_json::json!("RUNNING")),
            ("browserOrWakeStarted", serde_json::json!(true)),
            ("liveAcceptanceVerified", serde_json::json!(true)),
            ("privateBody", serde_json::json!("refused")),
        ] {
            let mut changed = result.clone();
            changed[key] = bad;
            assert!(
                !local_user_complete_reply_matches(&changed, &payload, &"b".repeat(64)),
                "{key}"
            );
        }
        for key in ["authorization", "requestSha256", "completeRecordSha256"] {
            let mut changed = result.clone();
            changed.as_object_mut().unwrap().remove(key);
            assert!(!local_user_complete_reply_matches(
                &changed,
                &payload,
                &"b".repeat(64)
            ));
        }
        let mut signed = result;
        let fields = signed.as_object_mut().unwrap();
        fields.remove("authorization");
        fields.remove("requestSha256");
        fields.insert("signedEnvelopeSha256".into(), "b".repeat(64).into());
        assert!(same_state_complete_reply_matches(
            &signed,
            &payload,
            &"b".repeat(64)
        ));
        assert!(!local_user_complete_reply_matches(
            &signed,
            &payload,
            &"b".repeat(64)
        ));
    }

    #[test]
    fn local_user_rollback_reply_retains_closed_failed_image_diagnostics() {
        let payload = serde_json::json!({"operation":"ROLLBACK_SAME_STATE_RELEASE",
            "approvalId":"local-rollback","installGeneration":2,"plannedSelectionSha256":"a".repeat(64),
            "stateSnapshot":{"root":{"volumeSerial":1}}});
        let result = serde_json::json!({"schemaVersion":3,"operation":"ROLLBACK_SAME_STATE_RELEASE",
            "approvalId":"local-rollback","installGeneration":2,"phase":"COMPLETE",
            "authorization":"LOCAL_USER_POLICY","requestSha256":"b".repeat(64),
            "selectedSha256":"a".repeat(64),"completeRecordSha256":"c".repeat(64),
            "runtimeState":"STOPPED","browserOrWakeStarted":false,"liveAcceptanceVerified":false,
            "failedCurrentImages":[{"name":"CatDeskWakeHost.exe","actualSha256":null,"byteLength":null,"identity":null},
                {"name":"CatDeskBinagotchy.exe","actualSha256":null,"byteLength":null,"identity":null}]});
        assert!(local_user_complete_reply_matches(
            &result,
            &payload,
            &"b".repeat(64)
        ));
        for variant in 0..4 {
            let mut changed = result.clone();
            match variant {
                0 => {
                    changed
                        .as_object_mut()
                        .unwrap()
                        .remove("failedCurrentImages");
                }
                1 => changed["failedCurrentImages"] = serde_json::json!([]),
                2 => changed["failedCurrentImages"][0]["privateBody"] = "refused".into(),
                _ => changed["failedCurrentImages"][0]["name"] = "CatDeskInstallBroker.exe".into(),
            }
            assert!(!local_user_complete_reply_matches(
                &changed,
                &payload,
                &"b".repeat(64)
            ));
        }
        assert!(!local_user_complete_reply_matches(
            &result,
            &payload,
            &"d".repeat(64)
        ));
    }

    #[test]
    fn local_user_client_request_admission_refuses_signed_noncanonical_and_maintenance_shapes() {
        use crate::install_broker_approval::same_state::{
            SameStateRollbackAuthorityV3, encode_local_user_selection_request_v1,
            tests::{envelope, fixture},
        };
        let (payload, _, key) = fixture();
        let request = encode_local_user_selection_request_v1(&payload).unwrap();
        assert_eq!(
            local_user_request_payload(&request).unwrap(),
            serde_json::to_value(&payload).unwrap()
        );
        assert!(local_user_request_payload(&envelope(&payload, &key)).is_err());
        let mut pretty = request.clone();
        pretty.push(b'\n');
        assert!(local_user_request_payload(&pretty).is_err());
        assert!(local_user_request_payload(&[]).is_err());
        assert!(local_user_request_payload(&vec![b'x'; MAX_APPROVAL_BYTES + 1]).is_err());
        for variant in 0..6 {
            let mut changed = payload.clone();
            match variant {
                0 => changed.operation = "INSTALL_BROKER".into(),
                1 => changed.install_generation = 0,
                2 => changed.approval_id = "invalid/id".into(),
                3 => changed.schema_version = 2,
                4 => {
                    changed.rollback_authority =
                        SameStateRollbackAuthorityV3::ReviewedSourceReconstruction {
                            release: payload.rollback_authority.release().clone(),
                            old_raw_selection_escrow_sha256: payload
                                .state_snapshot
                                .current
                                .sha256
                                .clone(),
                            reconstruction_receipt_sha256: "f".repeat(64),
                        }
                }
                _ => {
                    let text = String::from_utf8(request.clone()).unwrap();
                    let dual = text.replacen('{', "{\"signatureHex\":\"00\",", 1);
                    assert!(local_user_request_payload(dual.as_bytes()).is_err());
                    continue;
                }
            }
            let raw = format!(
                "{{\"authorization\":\"LOCAL_USER_POLICY\",\"payload\":{}}}",
                serde_json::to_string(&changed).unwrap()
            );
            assert!(local_user_request_payload(raw.as_bytes()).is_err());
        }
    }
    use std::sync::atomic::{AtomicU64, Ordering};

    const PIPE_ACCESS_DUPLEX: u32 = 3;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const PIPE_READMODE_MESSAGE: u32 = 2;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 8;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    static NEXT: AtomicU64 = AtomicU64::new(1);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            instances: u32,
            out_size: u32,
            in_size: u32,
            timeout: u32,
            security: *mut c_void,
        ) -> *mut c_void;
        fn ConnectNamedPipe(pipe: *mut c_void, overlapped: *mut c_void) -> i32;
        fn PeekNamedPipe(
            pipe: *mut c_void,
            buffer: *mut c_void,
            size: u32,
            read: *mut u32,
            available: *mut u32,
            left: *mut u32,
        ) -> i32;
        fn ReadFile(
            file: *mut c_void,
            buffer: *mut c_void,
            size: u32,
            read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn GetCurrentProcessId() -> u32;
    }

    fn fixture_pipe_name() -> String {
        let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
        format!(
            r"\\.\pipe\CatDeskBrokerClientFixture-{}-{suffix}",
            std::process::id()
        )
    }

    fn fixture_server(name: &str) -> OwnedHandle {
        owned(
            unsafe {
                CreateNamedPipeW(
                    wide(name).as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    4096,
                    4096,
                    0,
                    ptr::null_mut(),
                )
            },
            "fixture create failed",
        )
        .unwrap()
    }

    fn fixture_pipe() -> (String, OwnedHandle) {
        let name = fixture_pipe_name();
        let server = fixture_server(&name);
        (name, server)
    }

    #[test]
    fn local_update_waits_for_an_absent_pipe_and_opens_it_once_without_writing() {
        let name = fixture_pipe_name();
        assert_eq!(
            try_open_client_pipe(&name).unwrap_err().raw_os_error(),
            Some(ERROR_FILE_NOT_FOUND)
        );
        let mut service_observations = 0;
        let mut server = None;
        let _pipe = wait_for_local_update_pipe(&name, Duration::from_secs(1), || {
            service_observations += 1;
            if service_observations == 2 {
                server = Some(fixture_server(&name));
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(service_observations, 3);
        let mut available = u32::MAX;
        assert_ne!(
            unsafe {
                PeekNamedPipe(
                    server.unwrap().as_raw_handle(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    &mut available,
                    ptr::null_mut(),
                )
            },
            0
        );
        assert_eq!(available, 0);
    }

    #[test]
    fn local_update_pipe_wait_refuses_busy_owner_change_and_timeout() {
        let (name, _server) = fixture_pipe();
        let _first_client = open_client_pipe(&name).unwrap();
        let mut service_observations = 0;
        let busy = wait_for_local_update_pipe(&name, Duration::from_secs(1), || {
            service_observations += 1;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(busy, "WAKE_BROKER_CLIENT_PIPE_UNAVAILABLE");
        assert_eq!(service_observations, 1);

        let name = fixture_pipe_name();
        let mut service_observations = 0;
        let changed = wait_for_local_update_pipe(&name, Duration::from_secs(1), || {
            service_observations += 1;
            if service_observations == 2 {
                return Err("WAKE_BROKER_CLIENT_SERVICE_MISMATCH".into());
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(changed, "WAKE_BROKER_CLIENT_SERVICE_MISMATCH");
        assert_eq!(service_observations, 2);

        let expired =
            wait_for_local_update_pipe(&name, Duration::from_millis(10), || Ok(())).unwrap_err();
        assert_eq!(
            expired,
            "WAKE_BROKER_CLIENT_LOCAL_PIPE_NOT_READY_NO_REQUEST"
        );
    }

    #[test]
    fn local_update_cleanup_requires_exact_process_exit_and_stopped_service() {
        use std::process::{Command, Stdio};
        let (current, _) = pinned_process(std::process::id()).unwrap();
        assert_eq!(
            observe_local_broker_exit(&current, std::process::id(), Duration::ZERO, || {
                panic!("SCM must not be consulted while the original process is still alive")
            }),
            LocalBrokerExit::default()
        );

        let lower_bound = current_filetime();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let upper_bound = current_filetime();
        let pid = child.id();
        let child_broker = FreshLocalBroker::from_start(
            &serde_json::json!({
                "status":"SCM_RUNNING_ONLY","authorization":"LOCAL_USER_POLICY",
                "serviceStarted":true,"processId":pid
            }),
            lower_bound,
            upper_bound,
        )
        .unwrap();
        let actual_creation = process_creation(&child).unwrap();
        let good = ServiceStatusProcess {
            service_type: SERVICE_WIN32_OWN_PROCESS,
            current_state: SERVICE_STOPPED,
            process_id: 0,
            ..ServiceStatusProcess::default()
        };
        let clean = observe_local_broker_exit(&child, pid, Duration::from_secs(5), || Ok(good));
        assert!(child.wait().unwrap().success());
        assert!(child_broker.matches(pid, actual_creation));
        assert_eq!(
            clean,
            LocalBrokerExit {
                process_exited: true,
                service_stopped: true
            }
        );
        let new_owner = ServiceStatusProcess {
            current_state: SERVICE_RUNNING,
            process_id: pid + 1,
            ..good
        };
        assert_eq!(
            observe_local_broker_exit(&child, pid, Duration::ZERO, || Ok(new_owner)),
            LocalBrokerExit {
                process_exited: true,
                service_stopped: false
            }
        );
    }

    #[test]
    fn local_update_lost_reply_requires_exact_terminal_ledger_and_owner_cleanup() {
        let request = "a".repeat(64);
        let pointer = "b".repeat(64);
        let payload =
            serde_json::json!({"installGeneration": 9, "plannedSelectionSha256": pointer});
        let record = serde_json::json!({
            "action":"install_broker_result","state":"COMPLETE","latestPhase":"complete",
            "installGeneration":9,"requestSha256":request,"plannedSelectionSha256":pointer,
            "lastRecordSha256":"c".repeat(64),"replayAuthorized":false,"liveAcceptanceVerified":false
        });
        let cleanup = LocalBrokerExit {
            process_exited: true,
            service_stopped: true,
        };
        let recovered =
            recovered_local_update_result(record.clone(), &payload, &request, cleanup).unwrap();
        assert_eq!(
            recovered["state"],
            "WAKE_LOCAL_UPDATE_COMPLETE_RECOVERED_FROM_LEDGER"
        );
        assert_eq!(recovered["recordedResult"], record);
        assert_eq!(recovered["replayAuthorized"], false);
        assert_eq!(recovered["liveAcceptanceVerified"], false);
        let retained = retained_local_update_result(record.clone(), &payload, &request).unwrap();
        assert_eq!(
            retained["state"],
            "WAKE_LOCAL_UPDATE_COMPLETE_RECORDED_ONLY"
        );
        assert_eq!(retained["recordedResult"], record);
        assert_eq!(retained["readOnly"], true);
        for field in [
            "clientObservedBrokerExit",
            "clientObservedBrokerStopped",
            "currentSelectionVerified",
            "serviceStarted",
            "replayAuthorized",
            "liveAcceptanceVerified",
        ] {
            assert_eq!(retained[field], false, "{field}");
        }
        assert!(
            recovered_local_update_result(
                record.clone(),
                &payload,
                &request,
                LocalBrokerExit {
                    process_exited: true,
                    service_stopped: false,
                }
            )
            .is_none()
        );
        for (field, value) in [
            ("state", serde_json::json!("INCOMPLETE_NO_RETRY")),
            ("latestPhase", serde_json::json!("pointer-switched")),
            ("latestPhase", serde_json::json!("COMPLETE")),
            ("installGeneration", serde_json::json!(8)),
            ("requestSha256", serde_json::json!("d".repeat(64))),
            ("plannedSelectionSha256", serde_json::json!("e".repeat(64))),
            ("lastRecordSha256", serde_json::json!("unverified")),
            ("replayAuthorized", serde_json::json!(true)),
            ("liveAcceptanceVerified", serde_json::json!(true)),
        ] {
            let mut changed = record.clone();
            changed[field] = value;
            assert!(
                recovered_local_update_result(changed.clone(), &payload, &request, cleanup)
                    .is_none()
            );
            assert!(retained_local_update_result(changed, &payload, &request).is_none());
        }
    }

    #[test]
    fn fixed_service_requires_running_own_process_and_same_pid() {
        let good = ServiceStatusProcess {
            service_type: SERVICE_WIN32_OWN_PROCESS,
            current_state: SERVICE_RUNNING,
            process_id: 42,
            ..ServiceStatusProcess::default()
        };
        assert!(service_matches(&good, 42));
        assert!(!service_matches(&good, 43));
        assert!(!service_matches(&good, 0));
        assert!(!service_matches(
            &ServiceStatusProcess {
                current_state: 1,
                ..good
            },
            42
        ));
        assert!(!service_matches(
            &ServiceStatusProcess {
                service_type: 0x20,
                ..good
            },
            42
        ));
        assert!(!service_matches(
            &ServiceStatusProcess {
                service_flags: 1,
                ..good
            },
            42
        ));
    }

    #[test]
    fn token_group_pointer_is_bounded_and_enabled_is_required() {
        let start = offset_of!(TokenGroupsOne, groups);
        let sid_offset = start + size_of::<SidAndAttributes>();
        let mut bytes = vec![0_u8; sid_offset + SYSTEM_SID_BYTES.len()];
        bytes[..4].copy_from_slice(&1_u32.to_le_bytes());
        bytes[sid_offset..].copy_from_slice(&SYSTEM_SID_BYTES);
        let entry = SidAndAttributes {
            sid: unsafe { bytes.as_mut_ptr().add(sid_offset).cast() },
            attributes: SE_GROUP_ENABLED,
        };
        unsafe {
            ptr::write_unaligned(
                bytes.as_mut_ptr().add(start).cast::<SidAndAttributes>(),
                entry,
            )
        };
        assert!(group_contains(&bytes, &SYSTEM_SID_BYTES, true).unwrap());
        let disabled = SidAndAttributes {
            attributes: 0,
            ..entry
        };
        unsafe {
            ptr::write_unaligned(
                bytes.as_mut_ptr().add(start).cast::<SidAndAttributes>(),
                disabled,
            )
        };
        assert!(!group_contains(&bytes, &SYSTEM_SID_BYTES, true).unwrap());
        assert!(group_contains(&bytes, &SYSTEM_SID_BYTES, false).unwrap());
        let outside = SidAndAttributes {
            sid: ptr::dangling_mut::<c_void>(),
            attributes: SE_GROUP_ENABLED,
        };
        unsafe {
            ptr::write_unaligned(
                bytes.as_mut_ptr().add(start).cast::<SidAndAttributes>(),
                outside,
            )
        };
        assert!(group_contains(&bytes, &SYSTEM_SID_BYTES, false).is_err());
        bytes[..4].copy_from_slice(&(MAX_TOKEN_GROUPS as u32 + 1).to_le_bytes());
        assert!(group_contains(&bytes, &SYSTEM_SID_BYTES, false).is_err());
    }

    #[test]
    fn isolated_same_user_squat_gets_no_approval_bytes() {
        let (name, server) = fixture_pipe();
        assert_ne!(name, FIXED_BROKER_PIPE_NAME);
        let client = open_client_pipe(&name).expect("client connects only");
        let mut reported_pid = 0;
        assert_ne!(
            unsafe { GetNamedPipeServerProcessId(client.as_raw_handle(), &mut reported_pid) },
            0
        );
        assert_eq!(reported_pid, unsafe { GetCurrentProcessId() });
        // The squatter's default current-user descriptor is not the fixed
        // SYSTEM/service/operator descriptor, even though its name is valid.
        let forged = expected_pipe_sddl("S-1-5-80-1", "S-1-5-21-1-2-3-1001").unwrap();
        assert!(!pipe_security_text(&client).unwrap().0.is_empty());
        assert!(exact_pipe_security(&client, &forged).is_err());
        let mut available = u32::MAX;
        assert_ne!(
            unsafe {
                PeekNamedPipe(
                    server.as_raw_handle(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    &mut available,
                    ptr::null_mut(),
                )
            },
            0
        );
        assert_eq!(available, 0);
    }

    #[test]
    fn isolated_overlapped_transport_writes_one_message() {
        let (name, server) = fixture_pipe();
        let client = open_client_pipe(&name).expect("fixture client");
        let reader = std::thread::spawn(move || {
            let connected = unsafe { ConnectNamedPipe(server.as_raw_handle(), ptr::null_mut()) };
            assert!(connected != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED);
            let mut bytes = [0_u8; 64];
            let mut read = 0;
            assert_ne!(
                unsafe {
                    ReadFile(
                        server.as_raw_handle(),
                        bytes.as_mut_ptr().cast(),
                        bytes.len() as u32,
                        &mut read,
                        ptr::null_mut(),
                    )
                },
                0
            );
            bytes[..read as usize].to_vec()
        });
        write_one_message(&client, b"isolated-one-message").unwrap();
        assert_eq!(reader.join().unwrap(), b"isolated-one-message");
    }
}
