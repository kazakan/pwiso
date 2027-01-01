//! Windows side: new logon session, per-session DOS device links, job object.

use crate::{Command, Console, Error, Limits, Mapping, Result};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Security::{DuplicateToken, RevertToSelf, SecurityImpersonation, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
    JobObjectBasicUIRestrictions, JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_UI_RESTRICTIONS,
    JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
    JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_AFFINITY,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS,
    JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessWithLogonW, GetExitCodeProcess, OpenProcess, OpenProcessToken, ResumeThread, SetThreadToken, TerminateProcess,
    WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, INFINITE, LOGON_NETCREDENTIALS_ONLY,
    PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, STARTF_USESTDHANDLES, STARTUPINFOW,
};

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

// The handles are plain kernel handles; using them from another thread is fine.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

pub(crate) struct Child {
    pub(crate) pid: u32,
    process: Handle,
    // Closing the job (when Child is dropped) kills the program and its children.
    job: Handle,
    // The mapping links are temporary kernel objects: they exist while we hold them.
    _links: Vec<Handle>,
}

// ntdll: object directories and symbolic links. Stable since NT 4, documented in the WDK.
#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: HANDLE,
    object_name: *const UnicodeString,
    attributes: u32,
    security_descriptor: *const std::ffi::c_void,
    security_quality_of_service: *const std::ffi::c_void,
}

const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const DIRECTORY_TRAVERSE_AND_CREATE: u32 = 0x0001 | 0x0002 | 0x0004 | 0x0008; // query, traverse, create object, create subdirectory
const SYMBOLIC_LINK_ALL_ACCESS: u32 = 0x000F_0001;

#[link(name = "ntdll")]
extern "system" {
    fn NtOpenDirectoryObject(handle: *mut HANDLE, access: u32, attributes: *const ObjectAttributes) -> i32;
    fn NtCreateSymbolicLinkObject(
        handle: *mut HANDLE,
        access: u32,
        attributes: *const ObjectAttributes,
        target: *const UnicodeString,
    ) -> i32;
    fn RtlNtStatusToDosError(status: i32) -> u32;
}

/// Run `f` with the NT name `name` (a UNICODE_STRING over `wide` without its NUL).
fn with_unicode<T>(wide: &[u16], f: impl FnOnce(&UnicodeString) -> T) -> T {
    let chars = wide.strip_suffix(&[0]).unwrap_or(wide);
    let bytes = (chars.len() * 2) as u16;
    f(&UnicodeString { length: bytes, maximum_length: bytes, buffer: chars.as_ptr() })
}

fn object_attributes(name: &UnicodeString, root: HANDLE) -> ObjectAttributes {
    ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: root,
        object_name: name,
        attributes: OBJ_CASE_INSENSITIVE,
        security_descriptor: null(),
        security_quality_of_service: null(),
    }
}

fn nt_error(what: &str, status: i32) -> Error {
    let code = unsafe { RtlNtStatusToDosError(status) };
    Error::io(format!("{what} failed (NTSTATUS {:#010x})", status as u32), std::io::Error::from_raw_os_error(code as i32))
}

impl Child {
    /// `timeout_ms`: None = wait forever. Ok(None) = still running.
    pub(crate) fn wait(&mut self, timeout_ms: Option<u32>) -> Result<Option<u32>> {
        match unsafe { WaitForSingleObject(self.process.0, timeout_ms.unwrap_or(INFINITE)) } {
            WAIT_OBJECT_0 => {
                let mut code = 0u32;
                if unsafe { GetExitCodeProcess(self.process.0, &mut code) } == 0 {
                    return Err(last_error("GetExitCodeProcess"));
                }
                Ok(Some(code))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(last_error("WaitForSingleObject")),
        }
    }

    /// Number of processes in the job that are still running.
    pub(crate) fn active_processes(&self) -> Result<u32> {
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&info) as u32;
        let ok = unsafe {
            QueryInformationJobObject(self.job.0, JobObjectBasicAccountingInformation, &mut info as *mut _ as *mut _, size, null_mut())
        };
        if ok == 0 {
            return Err(last_error("QueryInformationJobObject"));
        }
        Ok(info.ActiveProcesses)
    }

    /// Ids of the processes in the job that are still running: the program and
    /// everything it started, however deep.
    pub(crate) fn process_ids(&self) -> Result<Vec<u32>> {
        let mut capacity = 64usize;
        loop {
            // JOBOBJECT_BASIC_PROCESS_ID_LIST: two u32 counts, then `capacity` ULONG_PTRs.
            let mut buf = vec![0usize; 1 + capacity];
            let size = (buf.len() * std::mem::size_of::<usize>()) as u32;
            let ok =
                unsafe { QueryInformationJobObject(self.job.0, JobObjectBasicProcessIdList, buf.as_mut_ptr() as *mut _, size, null_mut()) };
            let assigned = buf[0] as u32 as usize;
            let listed = (buf[0] >> 32) as usize;
            if ok != 0 && listed >= assigned {
                // A process that has just exited can still be listed for a moment.
                return Ok(buf[1..1 + listed].iter().map(|&p| p as u32).filter(|&p| self.is_running(p)).collect());
            }
            if ok == 0 && unsafe { GetLastError() } != windows_sys::Win32::Foundation::ERROR_MORE_DATA {
                return Err(last_error("QueryInformationJobObject"));
            }
            capacity = assigned.max(capacity) * 2;
        }
    }

    fn is_running(&self, pid: u32) -> bool {
        if pid == self.pid {
            return unsafe { WaitForSingleObject(self.process.0, 0) } == WAIT_TIMEOUT;
        }
        let h = Handle(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) });
        // Not openable: gone, or (rarely) not ours to open; listed by the job, so count it.
        h.0.is_null() || unsafe { WaitForSingleObject(h.0, 0) } == WAIT_TIMEOUT
    }

    pub(crate) fn kill(&mut self) -> Result<()> {
        if unsafe { TerminateJobObject(self.job.0, 1) } == 0 {
            return Err(last_error("TerminateJobObject"));
        }
        Ok(())
    }
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn last_error(what: &str) -> Error {
    let code = unsafe { GetLastError() };
    Error::io(format!("{what} failed"), std::io::Error::from_raw_os_error(code as i32))
}

/// Append one argument, quoted the way CommandLineToArgvW and the MSVC runtime
/// read it back.
fn quote(arg: &OsStr, out: &mut Vec<u16>) {
    const BS: u16 = b'\\' as u16;
    const QT: u16 = b'"' as u16;
    let a: Vec<u16> = arg.encode_wide().collect();
    let plain = !a.is_empty() && !a.iter().any(|&c| c == b' ' as u16 || c == b'\t' as u16 || c == b'\n' as u16 || c == 0x0b || c == QT);
    if plain {
        out.extend(a);
        return;
    }
    out.push(QT);
    let mut backslashes = 0;
    for c in a {
        if c == BS {
            backslashes += 1;
            continue;
        }
        let n = if c == QT { backslashes * 2 + 1 } else { backslashes };
        out.extend(std::iter::repeat_n(BS, n));
        out.push(c);
        backslashes = 0;
    }
    out.extend(std::iter::repeat_n(BS, backslashes * 2));
    out.push(QT);
}

pub(crate) fn command_line(cmd: &Command) -> Vec<u16> {
    let mut s = Vec::new();
    quote(&cmd.program, &mut s);
    for a in &cmd.args {
        s.push(b' ' as u16);
        quote(a, &mut s);
    }
    s.push(0);
    s
}

/// The caller's environment plus the overrides, as a sorted UTF-16 block. We always
/// pass a block: with none, the new logon session would build one from the profile
/// of the (placeholder) netonly user.
pub(crate) fn env_block(cmd: &Command) -> Vec<u16> {
    let upper = |k: &OsStr| k.to_string_lossy().to_uppercase();
    let mut vars: Vec<_> = match &cmd.base_env {
        Some(v) => v.clone(),
        None => std::env::vars_os().collect(),
    };
    if cmd.clean_env {
        vars.retain(|(k, _)| crate::CLEAN_ENV_KEEP.contains(&upper(k).as_str()));
        let root = vars.iter().find(|(k, _)| upper(k) == "SYSTEMROOT").map(|(_, v)| v.to_string_lossy().into_owned());
        let root = root.unwrap_or_else(|| r"C:\Windows".into());
        vars.push(("Path".into(), format!(r"{root}\system32;{root};{root}\System32\Wbem;{root}\System32\WindowsPowerShell\v1.0\").into()));
    }
    for (k, v) in &cmd.env {
        vars.retain(|(ek, _)| upper(ek) != upper(k));
        vars.push((k.clone(), v.clone()));
    }
    vars.sort_by_key(|(k, _)| upper(k));
    let mut block = Vec::new();
    for (k, v) in vars {
        block.extend(k.encode_wide());
        block.push(b'=' as u16);
        block.extend(v.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn set_info<T>(job: HANDLE, class: i32, info: &T) -> Result<()> {
    if unsafe { SetInformationJobObject(job, class, info as *const T as *const _, std::mem::size_of::<T>() as u32) } == 0 {
        return Err(last_error("SetInformationJobObject"));
    }
    Ok(())
}

/// A job that kills its processes when the last handle to it closes, with `limits`.
fn make_job(limits: &Limits) -> Result<Handle> {
    let job = Handle(unsafe { CreateJobObjectW(null(), null()) });
    if job.0.is_null() {
        return Err(last_error("CreateJobObject"));
    }
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    let basic = &mut info.BasicLimitInformation;
    basic.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if let Some(bytes) = limits.memory {
        basic.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
        info.JobMemoryLimit = bytes;
    }
    let basic = &mut info.BasicLimitInformation;
    if let Some(mask) = limits.affinity {
        basic.LimitFlags |= JOB_OBJECT_LIMIT_AFFINITY;
        basic.Affinity = mask;
    }
    if limits.no_crash_dialog {
        // Every process in the job gets SEM_NOGPFAULTERRORBOX.
        basic.LimitFlags |= JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    }
    if let Some(n) = limits.processes {
        basic.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        basic.ActiveProcessLimit = n;
    }
    set_info(job.0, JobObjectExtendedLimitInformation, &info)?;
    if let Some(percent) = limits.cpu_rate {
        let mut cpu: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = unsafe { std::mem::zeroed() };
        cpu.ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
        cpu.Anonymous.CpuRate = percent * 100; // in 1/100 of a percent
        set_info(job.0, JobObjectCpuRateControlInformation, &cpu)?;
    }
    let mut ui = 0;
    if limits.block_clipboard {
        ui |= JOB_OBJECT_UILIMIT_READCLIPBOARD | JOB_OBJECT_UILIMIT_WRITECLIPBOARD;
    }
    if limits.private_atoms {
        ui |= JOB_OBJECT_UILIMIT_GLOBALATOMS;
    }
    if limits.isolate_windows {
        // USER handles (windows, hooks, menus) of processes outside the job are off limits
        // to the job. The other direction is not restricted.
        ui |= JOB_OBJECT_UILIMIT_HANDLES;
    }
    if limits.protect_system {
        ui |= JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
            | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
            | JOB_OBJECT_UILIMIT_EXITWINDOWS
            | JOB_OBJECT_UILIMIT_DESKTOP;
    }
    if ui != 0 {
        set_info(job.0, JobObjectBasicUIRestrictions, &JOBOBJECT_BASIC_UI_RESTRICTIONS { UIRestrictionsClass: ui })?;
    }
    Ok(job)
}
/// Create the links in the DOS device directory of the logon session of `process`.
/// `\??` resolves to the directory of the caller's effective token, so we
/// impersonate `process` while opening it. The links are created directly rather
/// than with DefineDosDevice, which refuses names that also exist globally
/// (`C:`, `COM1`) with ERROR_ACCESS_DENIED.
fn create_links(process: HANDLE, maps: &[Mapping]) -> Result<Vec<Handle>> {
    if maps.is_empty() {
        return Ok(vec![]);
    }
    let mut token = null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_DUPLICATE | TOKEN_IMPERSONATE | TOKEN_QUERY, &mut token) } == 0 {
        return Err(last_error("OpenProcessToken"));
    }
    let token = Handle(token);
    let mut imp = null_mut();
    if unsafe { DuplicateToken(token.0, SecurityImpersonation, &mut imp) } == 0 {
        return Err(last_error("DuplicateToken"));
    }
    let imp = Handle(imp);
    if unsafe { SetThreadToken(null(), imp.0) } == 0 {
        return Err(last_error("SetThreadToken"));
    }
    let mut dir = null_mut();
    let status = with_unicode(&wide(r"\??"), |name| unsafe {
        NtOpenDirectoryObject(&mut dir, DIRECTORY_TRAVERSE_AND_CREATE, &object_attributes(name, null_mut()))
    });
    unsafe { RevertToSelf() };
    if status < 0 {
        return Err(nt_error(r"opening the new logon session's \??", status));
    }
    let dir = Handle(dir);
    let mut links = Vec::with_capacity(maps.len());
    for m in maps {
        let mut link = null_mut();
        let status = with_unicode(&wide(&m.name), |name| {
            with_unicode(&wide(&m.target), |target| unsafe {
                NtCreateSymbolicLinkObject(&mut link, SYMBOLIC_LINK_ALL_ACCESS, &object_attributes(name, dir.0), target)
            })
        });
        if status < 0 {
            return Err(nt_error(&format!("defining {} -> {}", m.name, m.target), status));
        }
        links.push(Handle(link));
    }
    Ok(links)
}

pub(crate) fn spawn(cmd: &Command) -> Result<Child> {
    let mut cmdline = command_line(cmd);
    let env = env_block(cmd);
    // With no directory the new session would start in System32.
    let cwd = match &cmd.cwd {
        Some(d) => d.clone(),
        None => std::env::current_dir().map_err(|e| Error::io("current directory", e))?,
    };
    let cwd = wide(&cwd);

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT;
    if cmd.console == Console::Inherit {
        // The secondary logon service duplicates these into the new process.
        si.dwFlags = STARTF_USESTDHANDLES;
        unsafe {
            si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
            si.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
            si.hStdError = GetStdHandle(STD_ERROR_HANDLE);
        }
        flags |= CREATE_NO_WINDOW;
    }
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    // netonly: the user name and password are only used for outbound network
    // logons; the process runs as the caller, in a fresh logon session.
    // seclogon is a demand-start service that stops when idle: several first calls at
    // once race its start, and the losers get ERROR_SERVICE_ALREADY_RUNNING. Retry those.
    // With a test account: a real logon as that user, with its profile loaded.
    const LOGON_WITH_PROFILE: u32 = 1;
    let (user, password, logon_flags) = match &cmd.logon {
        Some((u, p)) => (wide(u), wide(p), LOGON_WITH_PROFILE),
        None => (wide("pwiso"), wide(""), LOGON_NETCREDENTIALS_ONLY),
    };
    let mut attempt = 0;
    let ok = loop {
        let ok = unsafe {
            CreateProcessWithLogonW(
                user.as_ptr(),
                wide(".").as_ptr(),
                password.as_ptr(),
                logon_flags,
                null(),
                cmdline.as_mut_ptr(),
                flags,
                env.as_ptr() as *const _,
                cwd.as_ptr(),
                &si,
                &mut pi,
            )
        };
        const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
        if ok == 0 && attempt < 20 && unsafe { GetLastError() } == ERROR_SERVICE_ALREADY_RUNNING {
            attempt += 1;
            std::thread::sleep(std::time::Duration::from_millis(50 * attempt));
            continue;
        }
        break ok;
    };
    if ok == 0 {
        return Err(last_error(&format!("starting `{}`", cmd.program.to_string_lossy())));
    }
    let process = Handle(pi.hProcess);
    let thread = Handle(pi.hThread);
    let abort = |e: Error| {
        unsafe { TerminateProcess(process.0, 1) };
        e
    };

    let job = make_job(&cmd.limits).map_err(abort)?;
    if unsafe { AssignProcessToJobObject(job.0, process.0) } == 0 {
        return Err(abort(last_error("AssignProcessToJobObject")));
    }
    let links = create_links(process.0, &cmd.maps).map_err(abort)?;
    if unsafe { ResumeThread(thread.0) } == u32::MAX {
        return Err(abort(last_error("ResumeThread")));
    }
    Ok(Child { pid: pi.dwProcessId, process, job, _links: links })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    fn argv(cmdline: &[u16]) -> Vec<OsString> {
        use windows_sys::Win32::UI::Shell::CommandLineToArgvW;
        let mut n = 0;
        let list = unsafe { CommandLineToArgvW(cmdline.as_ptr(), &mut n) };
        (0..n as usize)
            .map(|i| unsafe {
                let p = *list.add(i);
                let len = (0..).take_while(|&j| *p.add(j) != 0).count();
                OsString::from_wide(std::slice::from_raw_parts(p, len))
            })
            .collect()
    }

    #[test]
    fn arguments_survive_quoting() {
        let args = ["plain", "with space", "q\"uote", "trail\\", "tr ail\\", "", "a\\\\\"b", "탭\t한글"];
        let mut c = Command::new(r"C:\Program Files\x.exe");
        c.args(args);
        let back = argv(&command_line(&c));
        assert_eq!(back[0], r"C:\Program Files\x.exe");
        assert_eq!(back[1..], args.map(OsString::from));
    }

    fn vars_of(c: &Command) -> Vec<String> {
        String::from_utf16(&env_block(c)).unwrap().split('\0').filter(|s| !s.is_empty()).map(String::from).collect()
    }

    #[test]
    fn clean_env_keeps_only_the_windows_basics() {
        let mut c = Command::new("x");
        c.clean_env(true).env("PWISO_MINE", "1").temp_dir(r"C:\pwiso-tmp");
        let vars = vars_of(&c);
        let keys: Vec<String> = vars.iter().map(|v| v.split('=').next().unwrap().to_uppercase()).collect();
        for k in &keys {
            assert!(crate::CLEAN_ENV_KEEP.contains(&k.as_str()) || k == "PATH" || k == "PWISO_MINE", "unexpected {k}");
        }
        assert!(keys.contains(&"SYSTEMROOT".into()) && keys.contains(&"PWISO_MINE".into()));
        let path = vars.iter().find(|v| v.to_uppercase().starts_with("PATH=")).unwrap();
        assert!(path.to_lowercase().contains(r"\system32;"), "{path}");
        assert!(!path.to_lowercase().contains(r"\.cargo\"), "caller's Path must not leak: {path}");
        assert!(vars.contains(&r"TEMP=C:\pwiso-tmp".to_string()) && vars.contains(&r"TMP=C:\pwiso-tmp".to_string()));
        assert_eq!(keys.iter().filter(|k| *k == "PATH").count(), 1);
    }

    #[test]
    fn clean_env_path_can_be_overridden() {
        let mut c = Command::new("x");
        c.clean_env(true).env("PATH", r"C:\tools");
        let vars = vars_of(&c);
        let paths: Vec<_> = vars.iter().filter(|v| v.to_uppercase().starts_with("PATH=")).collect();
        assert_eq!(paths, [&r"PATH=C:\tools".to_string()]);
    }

    #[test]
    fn env_overrides_replace_case_insensitively() {
        let mut c = Command::new("x");
        c.env("path", "only-this").env("PWISO_NEW", "1");
        let block = String::from_utf16(&env_block(&c)).unwrap();
        let vars: Vec<&str> = block.split('\0').filter(|s| !s.is_empty()).collect();
        let paths: Vec<_> = vars.iter().filter(|v| v.to_uppercase().starts_with("PATH=")).collect();
        assert_eq!(paths, [&"path=only-this"]);
        assert!(vars.contains(&"PWISO_NEW=1"));
        assert!(block.ends_with("\0\0"));
        let mut sorted = vars.clone();
        sorted.sort_by_key(|v| v.split('=').next().unwrap().to_uppercase());
        assert_eq!(vars, sorted);
    }
}
