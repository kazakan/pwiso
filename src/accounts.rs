//! Test accounts: local Windows users that pwiso creates once and then runs programs
//! as, so each running copy has its own registry (`HKEY_CURRENT_USER`), `AppData`
//! and user folders.
//!
//! [`create`] and [`delete`] change the machine's user accounts and need an
//! administrator. Passwords are random, stored only encrypted with DPAPI for the
//! Windows user who ran [`create`], in [`store_dir`]; only that
//! user can start programs as the accounts. The accounts are hidden from the sign-in
//! screen and are ordinary (non-administrator) members of the local Users group.
//!
//! Programs run as an account with [`Command::account`](crate::Command::account)
//! still open their windows on the caller's desktop.

use crate::{Error, Result};
use std::ffi::{c_void, OsStr};
use std::fs::File;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};

/// Default name prefix: accounts are called `pwiso-1`, `pwiso-2`, ...
pub const DEFAULT_PREFIX: &str = "pwiso-";

/// A test account pwiso has a password for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    name: String,
}

impl Account {
    /// The Windows user name, e.g. `pwiso-1`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// True if a program is running as this account right now (through pwiso).
    pub fn in_use(&self) -> bool {
        lease(&self.name).is_err()
    }
}

#[repr(C)]
struct Blob {
    len: u32,
    data: *mut u8,
}

#[repr(C)]
struct UserInfo1 {
    name: *const u16,
    password: *const u16,
    password_age: u32,
    privilege: u32,
    home_dir: *const u16,
    comment: *const u16,
    flags: u32,
    script_path: *const u16,
}

#[link(name = "netapi32")]
extern "system" {
    fn NetUserAdd(server: *const u16, level: u32, buf: *const c_void, parm_err: *mut u32) -> u32;
    fn NetUserDel(server: *const u16, name: *const u16) -> u32;
    fn NetUserSetInfo(server: *const u16, name: *const u16, level: u32, buf: *const c_void, parm_err: *mut u32) -> u32;
    fn NetLocalGroupAddMembers(server: *const u16, group: *const u16, level: u32, buf: *const c_void, count: u32) -> u32;
}

#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(
        input: *const Blob,
        descr: *const u16,
        entropy: *const Blob,
        reserved: *const c_void,
        prompt: *const c_void,
        flags: u32,
        out: *mut Blob,
    ) -> i32;
    fn CryptUnprotectData(
        input: *const Blob,
        descr: *mut *mut u16,
        entropy: *const Blob,
        reserved: *const c_void,
        prompt: *const c_void,
        flags: u32,
        out: *mut Blob,
    ) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn LookupAccountNameW(
        system: *const u16,
        name: *const u16,
        sid: *mut c_void,
        sid_len: *mut u32,
        domain: *mut u16,
        domain_len: *mut u32,
        kind: *mut i32,
    ) -> i32;
    fn LookupAccountSidW(
        system: *const u16,
        sid: *const c_void,
        name: *mut u16,
        name_len: *mut u32,
        domain: *mut u16,
        domain_len: *mut u32,
        kind: *mut i32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: *const c_void, out: *mut *mut u16) -> i32;
    fn CreateWellKnownSid(kind: i32, domain: *const c_void, sid: *mut c_void, len: *mut u32) -> i32;
    fn RegSetKeyValueW(key: isize, subkey: *const u16, value: *const u16, kind: u32, data: *const c_void, len: u32) -> i32;
    fn RegDeleteKeyValueW(key: isize, subkey: *const u16, value: *const u16) -> i32;
}

#[link(name = "userenv")]
extern "system" {
    fn CreateProfile(sid: *const u16, name: *const u16, path: *mut u16, len: u32) -> i32;
    fn DeleteProfileW(sid: *const u16, path: *const u16, machine: *const u16) -> i32;
}

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptGenRandom(alg: *mut c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
}

const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
const HIDE_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList";
const NERR_USER_EXISTS: u32 = 2224;
const NERR_USER_NOT_FOUND: u32 = 2221;
const ERROR_MEMBER_IN_ALIAS: u32 = 1378;
const WIN_BUILTIN_USERS_SID: i32 = 27;

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn from_wide(p: *const u16) -> String {
    let len = (0..).take_while(|&i| unsafe { *p.add(i) } != 0).count();
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) })
}

fn win_error(what: &str, code: u32) -> Error {
    Error::io(what.to_string(), std::io::Error::from_raw_os_error(code as i32))
}

fn last_error(what: &str) -> Error {
    Error::io(what.to_string(), std::io::Error::last_os_error())
}

/// Where the encrypted passwords and lease files live: `%PWISO_ACCOUNT_STORE%` if
/// set, else `%LOCALAPPDATA%\pwiso\accounts`.
pub fn store_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("PWISO_ACCOUNT_STORE").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("pwiso").join("accounts")
}

fn password_file(name: &str) -> PathBuf {
    store_dir().join(format!("{name}.dpapi"))
}

/// `pwiso-1`: a valid, unused-looking Windows user name.
pub(crate) fn check_account_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 20
        && !name.ends_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if ok {
        Ok(())
    } else {
        Err(Error::msg(format!("bad account name `{name}` (letters, digits, - _ . only, at most 20 characters)")))
    }
}

/// A random password with upper and lower case letters, digits and symbols, so it
/// meets the usual complexity policy.
pub(crate) fn random_password() -> Result<String> {
    const SETS: [&[u8]; 4] = [b"ABCDEFGHJKLMNPQRSTUVWXYZ", b"abcdefghijkmnopqrstuvwxyz", b"23456789", b"!#%+-.:=?@_~"];
    let mut bytes = [0u8; 32];
    if unsafe { BCryptGenRandom(null_mut(), bytes.as_mut_ptr(), bytes.len() as u32, 2) } < 0 {
        return Err(Error::msg("BCryptGenRandom failed"));
    }
    let all: Vec<u8> = SETS.concat();
    // The first four characters come one from each set, the rest from all of them.
    let mut pw: Vec<u8> = bytes
        .iter()
        .enumerate()
        .map(|(i, b)| if i < 4 { SETS[i][*b as usize % SETS[i].len()] } else { all[*b as usize % all.len()] })
        .collect();
    let n = pw.len();
    pw.rotate_left(bytes[0] as usize % n);
    Ok(String::from_utf8(pw).expect("ascii"))
}

fn protect(data: &[u8]) -> Result<Vec<u8>> {
    let input = Blob { len: data.len() as u32, data: data.as_ptr() as *mut u8 };
    let mut out = Blob { len: 0, data: null_mut() };
    let descr = wide("pwiso test account");
    if unsafe {
        CryptProtectData(&input, descr.as_ptr(), null(), null(), null(), 1 /* UI_FORBIDDEN */, &mut out)
    } == 0
    {
        return Err(last_error("encrypting the password (CryptProtectData)"));
    }
    let v = unsafe { std::slice::from_raw_parts(out.data, out.len as usize) }.to_vec();
    unsafe { LocalFree(out.data as _) };
    Ok(v)
}

fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    let input = Blob { len: data.len() as u32, data: data.as_ptr() as *mut u8 };
    let mut out = Blob { len: 0, data: null_mut() };
    if unsafe { CryptUnprotectData(&input, null_mut(), null(), null(), null(), 1, &mut out) } == 0 {
        return Err(last_error("decrypting the password (CryptUnprotectData); was the account created by another Windows user?"));
    }
    let v = unsafe { std::slice::from_raw_parts(out.data, out.len as usize) }.to_vec();
    unsafe { LocalFree(out.data as _) };
    Ok(v)
}

pub(crate) fn save_password(name: &str, password: &str) -> Result<()> {
    std::fs::create_dir_all(store_dir()).map_err(|e| Error::io("creating the account store", e))?;
    std::fs::write(password_file(name), protect(password.as_bytes())?).map_err(|e| Error::io(format!("saving the password of {name}"), e))
}

pub(crate) fn load_password(name: &str) -> Result<String> {
    let data = std::fs::read(password_file(name))
        .map_err(|e| Error::io(format!("no stored password for test account `{name}` (create it with `pwiso accounts create`)"), e))?;
    String::from_utf8(unprotect(&data)?).map_err(|_| Error::msg(format!("stored password of {name} is damaged")))
}

/// The accounts pwiso has passwords for, in name order.
pub fn list() -> Result<Vec<Account>> {
    let dir = store_dir();
    let mut names: Vec<String> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries.filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".dpapi").map(String::from)).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(Error::io("reading the account store", e)),
    };
    names.sort_by_key(|n| (n.len(), n.clone()));
    Ok(names.into_iter().map(|name| Account { name }).collect())
}

/// Exclusive use of an account while a program runs as it: an open lease file that
/// nobody else can open. Dropping it (or the process ending) frees the account.
#[derive(Debug)]
pub struct Lease(#[allow(dead_code)] File);

pub(crate) fn lease(name: &str) -> Result<Lease> {
    std::fs::create_dir_all(store_dir()).map_err(|e| Error::io("creating the account store", e))?;
    let f =
        std::fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(store_dir().join(format!("{name}.lease")));
    match f {
        Ok(f) => Ok(Lease(f)),
        Err(e) if e.raw_os_error() == Some(32) => Err(Error::io(format!("test account `{name}` is in use"), e)),
        Err(e) => Err(Error::io(format!("taking test account `{name}`"), e)),
    }
}

/// Pick a free account among those pwiso has and take it.
pub(crate) fn lease_any() -> Result<(String, Lease)> {
    let all = list()?;
    if all.is_empty() {
        return Err(Error::msg("no test accounts (create some with `pwiso accounts create N` as administrator)"));
    }
    for a in &all {
        if let Ok(l) = lease(&a.name) {
            return Ok((a.name.clone(), l));
        }
    }
    Err(Error::msg(format!("all {} test accounts are in use", all.len())))
}

fn sid_of(name: &str) -> Result<Vec<u8>> {
    let mut sid = vec![0u8; 256];
    let (mut sid_len, mut dom_len, mut kind) = (sid.len() as u32, 256u32, 0i32);
    let mut dom = vec![0u16; 256];
    let n = wide(name);
    if unsafe { LookupAccountNameW(null(), n.as_ptr(), sid.as_mut_ptr() as _, &mut sid_len, dom.as_mut_ptr(), &mut dom_len, &mut kind) }
        == 0
    {
        return Err(last_error(&format!("looking up account `{name}`")));
    }
    sid.truncate(sid_len as usize);
    Ok(sid)
}

fn sid_string(sid: &[u8]) -> Result<String> {
    let mut out = null_mut();
    if unsafe { ConvertSidToStringSidW(sid.as_ptr() as _, &mut out) } == 0 {
        return Err(last_error("ConvertSidToStringSid"));
    }
    let s = from_wide(out);
    unsafe { LocalFree(out as _) };
    Ok(s)
}

/// The local name of the built-in Users group (it is translated on non-English Windows).
fn users_group() -> Result<Vec<u16>> {
    let mut sid = [0u8; 68];
    let mut len = sid.len() as u32;
    if unsafe { CreateWellKnownSid(WIN_BUILTIN_USERS_SID, null(), sid.as_mut_ptr() as _, &mut len) } == 0 {
        return Err(last_error("CreateWellKnownSid"));
    }
    let (mut name, mut dom) = (vec![0u16; 256], vec![0u16; 256]);
    let (mut nl, mut dl, mut kind) = (256u32, 256u32, 0i32);
    if unsafe { LookupAccountSidW(null(), sid.as_ptr() as _, name.as_mut_ptr(), &mut nl, dom.as_mut_ptr(), &mut dl, &mut kind) } == 0 {
        return Err(last_error("looking up the Users group"));
    }
    name.truncate(nl as usize);
    name.push(0);
    Ok(name)
}

/// One account: create it (or reset its password if it exists), put it in Users,
/// hide it from the sign-in screen, create its profile, store its password.
fn create_one(name: &str) -> Result<()> {
    let password = random_password()?;
    let (n, pw) = (wide(name), wide(&password));
    let comment = wide("Test account made by pwiso; remove with `pwiso accounts delete`");
    let info = UserInfo1 {
        name: n.as_ptr(),
        password: pw.as_ptr(),
        password_age: 0,
        privilege: 1, // USER_PRIV_USER
        home_dir: null(),
        comment: comment.as_ptr(),
        flags: 0x0001 | 0x0040 | 0x1_0000, // UF_SCRIPT | UF_PASSWD_CANT_CHANGE | UF_DONT_EXPIRE_PASSWD
        script_path: null(),
    };
    let mut parm = 0;
    match unsafe { NetUserAdd(null(), 1, &info as *const _ as _, &mut parm) } {
        0 => {}
        NERR_USER_EXISTS => {
            // Ours from an earlier run whose password was lost: give it a new one.
            let level_1003 = pw.as_ptr();
            let r = unsafe { NetUserSetInfo(null(), n.as_ptr(), 1003, &level_1003 as *const _ as _, &mut parm) };
            if r != 0 {
                return Err(win_error(&format!("resetting the password of existing account `{name}`"), r));
            }
        }
        5 => return Err(win_error(&format!("creating account `{name}` (run as administrator)"), 5)),
        r => return Err(win_error(&format!("creating account `{name}`"), r)),
    }
    let sid = sid_of(name)?;
    let member = sid.as_ptr();
    let group = users_group()?;
    match unsafe { NetLocalGroupAddMembers(null(), group.as_ptr(), 0, &member as *const _ as _, 1) } {
        0 | ERROR_MEMBER_IN_ALIAS => {}
        r => return Err(win_error(&format!("adding `{name}` to the Users group"), r)),
    }
    let zero = 0u32;
    let r = unsafe {
        RegSetKeyValueW(HKEY_LOCAL_MACHINE, wide(HIDE_KEY).as_ptr(), n.as_ptr(), 4 /* REG_DWORD */, &zero as *const u32 as _, 4)
    };
    if r != 0 {
        return Err(win_error(&format!("hiding `{name}` from the sign-in screen"), r as u32));
    }
    // Create the profile now, so the first test run doesn't pay for it.
    let mut path = [0u16; 260];
    let hr = unsafe { CreateProfile(wide(sid_string(&sid)?).as_ptr(), n.as_ptr(), path.as_mut_ptr(), path.len() as u32) };
    const HRESULT_ALREADY_EXISTS: i32 = 0x800700B7_u32 as i32;
    if hr < 0 && hr != HRESULT_ALREADY_EXISTS {
        return Err(Error::msg(format!("creating the profile of `{name}` failed (HRESULT {hr:#010x})")));
    }
    save_password(name, &password)
}

/// Create (or refresh) `count` test accounts named `{prefix}1` to `{prefix}{count}`.
/// Needs an administrator. Returns their names.
pub fn create(count: u32, prefix: &str) -> Result<Vec<String>> {
    if count == 0 || count > 64 {
        return Err(Error::msg("count must be between 1 and 64"));
    }
    let names: Vec<String> = (1..=count).map(|i| format!("{prefix}{i}")).collect();
    for n in &names {
        check_account_name(n)?;
    }
    for n in &names {
        create_one(n)?;
    }
    Ok(names)
}

/// Delete the test accounts pwiso has (all, or those whose names start with
/// `prefix`): their profiles (user folder and registry), the users themselves and
/// the stored passwords. Needs an administrator. Returns the names deleted.
pub fn delete(prefix: Option<&str>) -> Result<Vec<String>> {
    let mut done = vec![];
    for a in list()? {
        if prefix.is_some_and(|p| !a.name.starts_with(p)) {
            continue;
        }
        let _lease = lease(&a.name).map_err(|e| Error::msg(format!("{e}; not deleting it")))?;
        let n = wide(&a.name);
        if let Ok(sid) = sid_of(&a.name) {
            // Best effort: no profile yet is fine.
            unsafe { DeleteProfileW(wide(sid_string(&sid)?).as_ptr(), null(), null()) };
        }
        match unsafe { NetUserDel(null(), n.as_ptr()) } {
            0 | NERR_USER_NOT_FOUND => {}
            r => return Err(win_error(&format!("deleting account `{}` (run as administrator)", a.name), r)),
        }
        unsafe { RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, wide(HIDE_KEY).as_ptr(), n.as_ptr()) };
        let _ = std::fs::remove_file(password_file(&a.name));
        drop(_lease);
        let _ = std::fs::remove_file(store_dir().join(format!("{}.lease", a.name)));
        done.push(a.name);
    }
    Ok(done)
}

/// Environment variables, as key/value pairs.
pub(crate) type Vars = Vec<(std::ffi::OsString, std::ffi::OsString)>;

/// The environment Windows gives `name` at sign-in (its own USERPROFILE, APPDATA,
/// TEMP, ...), as key/value pairs. Read from `cmd /c set` started as the account with
/// no environment of ours, the one way to get it without an administrator (a token
/// from LogonUser has no profile loaded, so CreateEnvironmentBlock gives the Default
/// profile''s). Cached: it doesn''t change while we run.
pub(crate) fn environment(name: &str, password: &str) -> Result<Vars> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: Mutex<Option<HashMap<String, Vars>>> = Mutex::new(None);
    if let Some(v) = CACHE.lock().unwrap().as_ref().and_then(|c| c.get(name)) {
        return Ok(v.clone());
    }
    let out = run_set(name, password)?;
    let vars: Vars = out
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| (k.into(), v.trim_end_matches('\r').into()))
        .collect();
    if !vars.iter().any(|(k, _)| k.eq_ignore_ascii_case("USERPROFILE")) {
        return Err(Error::msg(format!("could not read the environment of `{name}`")));
    }
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(name.to_string(), vars.clone());
    Ok(vars)
}

fn run_set(name: &str, password: &str) -> Result<String> {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::System::Threading::{
        CreateProcessWithLogonW, WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
    };
    #[link(name = "kernel32")]
    extern "system" {
        fn CreatePipe(read: *mut HANDLE, write: *mut HANDLE, sa: *const SECURITY_ATTRIBUTES, size: u32) -> i32;
        fn ReadFile(file: HANDLE, buf: *mut u8, len: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let (mut read, mut write) = (null_mut(), null_mut());
    if unsafe { CreatePipe(&mut read, &mut write, &sa, 0) } == 0 {
        return Err(last_error("CreatePipe"));
    }
    unsafe { SetHandleInformation(read, HANDLE_FLAG_INHERIT, 0) };
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let mut cmdline = wide(format!(r#""{root}\System32\cmd.exe" /d /u /c set"#));
    let cwd = wide(format!(r"{root}\System32"));
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdOutput = write;
    si.hStdError = write;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessWithLogonW(
            wide(name).as_ptr(),
            wide(".").as_ptr(),
            wide(password).as_ptr(),
            1, // LOGON_WITH_PROFILE
            null(),
            cmdline.as_mut_ptr(),
            CREATE_NO_WINDOW,
            null(), // the account's own environment
            cwd.as_ptr(),
            &si,
            &mut pi,
        )
    };
    unsafe { CloseHandle(write) };
    if ok == 0 {
        let e = last_error(&format!("signing in test account `{name}`"));
        unsafe { CloseHandle(read) };
        return Err(e);
    }
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut n = 0u32;
        if unsafe { ReadFile(read, buf.as_mut_ptr(), buf.len() as u32, &mut n, null_mut()) } == 0 || n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n as usize]);
    }
    unsafe {
        WaitForSingleObject(pi.hProcess, 10_000);
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
        CloseHandle(read);
    }
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    Ok(String::from_utf16_lossy(&units))
}
/// Give `name` modify rights on `dir` and everything in it (for folders pwiso makes
/// for a run: --map-copy copies and the --temp folder).
pub(crate) fn grant(name: &str, dir: &std::path::Path) -> Result<()> {
    let o = std::process::Command::new("icacls")
        .arg(dir)
        .args(["/grant", &format!("{name}:(OI)(CI)M"), "/T", "/C", "/Q"])
        .output()
        .map_err(|e| Error::io("running icacls", e))?;
    if !o.status.success() {
        return Err(Error::msg(format!(
            "granting `{name}` access to `{}` failed: {}",
            dir.display(),
            String::from_utf8_lossy(&o.stderr).trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_random_and_complex() {
        let a = random_password().unwrap();
        let b = random_password().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(a.chars().any(|c| c.is_ascii_uppercase()));
        assert!(a.chars().any(|c| c.is_ascii_lowercase()));
        assert!(a.chars().any(|c| c.is_ascii_digit()));
        assert!(a.chars().any(|c| !c.is_ascii_alphanumeric()));
    }

    #[test]
    fn dpapi_round_trip() {
        let secret = b"not a real password";
        let sealed = protect(secret).unwrap();
        assert!(!sealed.windows(secret.len()).any(|w| w == secret), "must not be stored in the clear");
        assert_eq!(unprotect(&sealed).unwrap(), secret);
        let mut broken = sealed.clone();
        let last = broken.len() - 1;
        broken[last] ^= 0xff;
        assert!(unprotect(&broken).is_err());
    }

    #[test]
    fn account_names() {
        for ok in ["pwiso-1", "a", "test_acct.2", "12345678901234567890"] {
            assert!(check_account_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "has space", "a/b", "x.", "123456789012345678901", "é"] {
            assert!(check_account_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn users_group_name_resolves() {
        let g = users_group().unwrap();
        assert!(g.len() > 1);
    }

    #[test]
    fn create_refuses_bad_counts_and_names() {
        assert!(create(0, DEFAULT_PREFIX).is_err());
        assert!(create(65, DEFAULT_PREFIX).is_err());
        assert!(create(1, "way-too-long-prefix-for-windows-").is_err());
    }
}
