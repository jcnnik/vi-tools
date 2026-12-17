//! NVIDIA driver profile of a build's program (larp.exe, vodka.exe, ...): the shader heap (crash
//! 0x887A0005) and G-SYNC.
//!
//! The same way as `larp.exe nv-profile` (larpcity/larp, apps/larp/src/nvprofile.rs, GPL-3.0-or-later):
//! the driver's own settings through nvapi64.dll, in the profile that already holds the program, else
//! in the build's own profile ("Larp (shader heap)" for larp.exe). So `larp.exe nv-profile` shows what
//! this sets, and `larp.exe nv-profile --remove` takes it away again. The driver finds programs by file
//! name only: every build that runs a larp.exe shares one profile.
//!
//! Setting ids from NVIDIA's NvApiDriverSettings.h (github.com/NVIDIA/nvapi):
//! - 0x001ABC0F shader heap in bytes, 512 MiB when unset; larp recommends 1024 or 2048 MiB.
//! - 0x1194F158 VRR_MODE: 0 off, 1 fullscreen only, 2 fullscreen and windowed.
//! - 0x10A879CF VRR_APP_OVERRIDE, the per-program "G-SYNC": 0 allow, 1 force off.
//!
//! G-SYNC off writes both into the profile; on deletes both again, so the global setting of the
//! NVIDIA Control Panel applies. Writing needs administrator rights: without them the window
//! starts this exe again elevated (UAC prompt) with `--nv-elevated`.

pub const HEAP: u32 = 0x001A_BC0F;
pub const VRR_MODE: u32 = 0x1194_F158;
pub const VRR_APP_OVERRIDE: u32 = 0x10A8_79CF;
pub const SIZES_MB: [u32; 2] = [1024, 2048];
pub const ELEVATED_ARG: &str = "--nv-elevated";

/// The programs a change is for, and the profile they go into when no profile holds them yet.
/// The status shown is the first program's.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub profile: String,
    pub exes: Vec<String>,
}

impl Target {
    pub fn new(profile: &str, exes: &[&str]) -> Self {
        Self { profile: profile.to_string(), exes: exes.iter().map(|e| e.to_string()).collect() }
    }

    pub fn exe(&self) -> &str {
        self.exes.first().map_or("", String::as_str)
    }
}

/// A plain file name ending in .exe: what the driver matches programs by.
fn valid_exe(e: &str) -> bool {
    e.to_ascii_lowercase().ends_with(".exe") && !e.contains(['\\', '/', ':', '"'])
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gsync {
    /// Turned off in larp.exe's profile.
    Off,
    /// Turned on in the profile by some other tool.
    On,
    /// Not in the profile: the global setting applies.
    Driver,
}

#[derive(Clone, Debug)]
pub struct Status {
    /// The profile that holds larp.exe, if any.
    pub profile: Option<String>,
    /// The shader heap in bytes, if larp.exe's profile sets one.
    pub heap: Option<u32>,
    pub gsync: Gsync,
    /// The profile's own VRR_MODE and VRR_APP_OVERRIDE values.
    pub vrr: (Option<u32>, Option<u32>),
    /// Whether the profile "Larp (shader heap)" exists (with or without larp.exe in it).
    pub ours_exists: bool,
}

impl Status {
    pub fn heap_mb(&self) -> Option<u32> {
        self.heap.map(|b| b >> 20)
    }

    pub fn heap_ok(&self) -> bool {
        self.heap_mb().is_some_and(|mb| mb >= SIZES_MB[0])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Change {
    pub heap_mb: Option<u32>,
    /// Some(true): G-SYNC off in the profile, Some(false): the profile's G-SYNC settings removed.
    pub gsync_off: Option<bool>,
}

#[derive(Debug)]
pub enum NvError {
    NeedsAdmin,
    Failed(String),
}

impl std::fmt::Display for NvError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            NvError::NeedsAdmin => write!(f, "the driver needs administrator rights"),
            NvError::Failed(s) => write!(f, "{s}"),
        }
    }
}

/// 2048 MiB for cards with 12 GB or more, 1024 MiB below, as larp's docs say.
pub fn recommended_mb(vram: Option<u64>) -> u32 {
    if vram.is_some_and(|v| v >= 11 << 30) {
        2048
    } else {
        1024
    }
}

/// What the profile's own values (None: not in the profile) mean for G-SYNC.
pub fn gsync_of(mode: Option<u32>, app: Option<u32>) -> Gsync {
    if mode == Some(0) || matches!(app, Some(1 | 2)) {
        Gsync::Off
    } else if mode.is_some() || app.is_some() {
        Gsync::On
    } else {
        Gsync::Driver
    }
}

pub fn args_of(c: Change, t: &Target, out: &str) -> Vec<String> {
    let mut a = vec![ELEVATED_ARG.to_string(), format!("profile={}", t.profile)];
    a.extend(t.exes.iter().map(|e| format!("exe={e}")));
    if let Some(mb) = c.heap_mb {
        a.push(format!("heap={mb}"));
    }
    if let Some(off) = c.gsync_off {
        a.push(format!("gsync={}", if off { "off" } else { "on" }));
    }
    a.push(format!("out={out}"));
    a
}

pub fn parse_args(args: &[String]) -> Result<(Change, Target, String), String> {
    let mut c = Change::default();
    let mut t = Target::new("", &[]);
    let mut out = None;
    for a in args {
        match a.split_once('=') {
            Some(("profile", v)) if !v.trim().is_empty() => t.profile = v.to_string(),
            Some(("exe", v)) if valid_exe(v) => t.exes.push(v.to_string()),
            Some(("heap", v)) => {
                let mb: u32 = v.parse().map_err(|_| format!("heap={v}"))?;
                if !SIZES_MB.contains(&mb) {
                    return Err(format!("heap={mb}: 1024 or 2048"));
                }
                c.heap_mb = Some(mb);
            }
            Some(("gsync", "off")) => c.gsync_off = Some(true),
            Some(("gsync", "on")) => c.gsync_off = Some(false),
            Some(("out", v)) => out = Some(v.to_string()),
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    if t.profile.is_empty() || t.exes.is_empty() {
        return Err("profile= or exe= missing".into());
    }
    Ok((c, t, out.ok_or("out= missing")?))
}

/// `vi-tools.exe --nv-elevated ...`: the elevated half. Writes what it did into out=.
pub fn run_elevated(args: &[String]) -> i32 {
    let (c, t, out) = match parse_args(args) {
        Ok(x) => x,
        Err(_) => return 3,
    };
    let (text, code) = match apply(c, &t) {
        Ok(lines) => (lines.join("\n"), 0),
        Err(e) => (e.to_string(), 1),
    };
    let _ = std::fs::write(out, text);
    code
}

/// Applies the change in this process, or elevated if the driver wants administrator rights.
pub fn apply_or_elevate(c: Change, t: &Target) -> Result<Vec<String>, String> {
    match apply(c, t) {
        Ok(lines) => Ok(lines),
        Err(NvError::NeedsAdmin) => elevated(c, t),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(windows)]
fn elevated(c: Change, t: &Target) -> Result<Vec<String>, String> {
    let out = std::env::temp_dir().join(format!("vi-tools-nv-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let params = args_of(c, t, &out.to_string_lossy()).iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let code = sys::run_as_admin(&exe, &params)?;
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    match code {
        0 => Ok(text.lines().map(str::to_string).collect()),
        _ if text.is_empty() => Err(format!("the elevated process ended with {code}")),
        _ => Err(text),
    }
}

#[cfg(not(windows))]
fn elevated(_: Change, _: &Target) -> Result<Vec<String>, String> {
    Err("Windows only".into())
}

/// Quotes one argument for the Windows command line (the rules std's args parsing reads back).
pub fn quote(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut s = String::from('"');
    let mut slashes = 0;
    for ch in a.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                s.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                s.push('"');
                slashes = 0;
            }
            _ => {
                s.extend(std::iter::repeat_n('\\', slashes));
                s.push(ch);
                slashes = 0;
            }
        }
    }
    s.extend(std::iter::repeat_n('\\', slashes * 2));
    s.push('"');
    s
}

#[cfg(windows)]
pub use drs::{apply, status};

#[cfg(not(windows))]
pub fn status(_: &Target) -> Result<Option<Status>, String> {
    Ok(None)
}

#[cfg(not(windows))]
pub fn apply(_: Change, _: &Target) -> Result<Vec<String>, NvError> {
    Err(NvError::Failed("Windows only".into()))
}

#[cfg(windows)]
mod sys {
    use std::path::Path;

    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Starts exe with params through UAC ("runas") and waits for its exit code.
    pub fn run_as_admin(exe: &Path, params: &str) -> Result<u32, String> {
        let (verb, file, params) = (wide("runas"), wide(&exe.to_string_lossy()), wide(params));
        // SAFETY: a zeroed SHELLEXECUTEINFOW is valid; the strings live through the call.
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;
        // SAFETY: as above.
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            let e = unsafe { GetLastError() };
            return Err(if e == ERROR_CANCELLED {
                "Administrator rights declined: nothing changed".into()
            } else {
                format!("Could not start with administrator rights (error {e})")
            });
        }
        if info.hProcess.is_null() {
            return Err("no process started".into());
        }
        let mut code = 0u32;
        // SAFETY: hProcess is ours (SEE_MASK_NOCLOSEPROCESS) and closed once.
        unsafe {
            WaitForSingleObject(info.hProcess, INFINITE);
            GetExitCodeProcess(info.hProcess, &mut code);
            CloseHandle(info.hProcess);
        }
        Ok(code)
    }
}

#[cfg(windows)]
mod drs {
    use std::ffi::c_void;

    use super::{gsync_of, Change, NvError, Status, Target, HEAP, VRR_APP_OVERRIDE, VRR_MODE};

    const UNICODE_LEN: usize = 2048;
    type Unicode = [u16; UNICODE_LEN];

    const OK: i32 = 0;
    const INVALID_USER_PRIVILEGE: i32 = -137;
    const SETTING_NOT_FOUND: i32 = -160;
    const PROFILE_NOT_FOUND: i32 = -163;
    const EXECUTABLE_NOT_FOUND: i32 = -166;
    /// NVDRS_CURRENT_PROFILE_LOCATION: the value is the profile's own, not inherited.
    const IN_PROFILE: u32 = 0;

    type Res<T> = Result<T, NvError>;

    fn fail(call: &str, status: i32) -> NvError {
        if status == INVALID_USER_PRIVILEGE {
            NvError::NeedsAdmin
        } else {
            NvError::Failed(format!("{call} failed (NVAPI status {status})"))
        }
    }

    const fn version<T>(v: u32) -> u32 {
        size_of::<T>() as u32 | (v << 16)
    }

    #[repr(C)]
    struct Profile {
        version: u32,
        name: Unicode,
        gpu_support: u32,
        is_predefined: u32,
        num_apps: u32,
        num_settings: u32,
    }

    #[repr(C)]
    struct Application {
        version: u32,
        is_predefined: u32,
        app_name: Unicode,
        friendly_name: Unicode,
        launcher: Unicode,
    }

    #[repr(C)]
    struct Setting {
        version: u32,
        name: Unicode,
        id: u32,
        kind: u32,
        location: u32,
        is_current_predefined: u32,
        is_predefined_valid: u32,
        predefined: [u8; 4100],
        current: [u8; 4100],
    }

    const _: () = assert!(size_of::<Profile>() == 4116);
    const _: () = assert!(size_of::<Application>() == 12296);
    const _: () = assert!(size_of::<Setting>() == 12320);

    fn unicode(s: &str) -> Box<Unicode> {
        let mut out = Box::new([0u16; UNICODE_LEN]);
        for (slot, unit) in out.iter_mut().take(UNICODE_LEN - 1).zip(s.encode_utf16()) {
            *slot = unit;
        }
        out
    }

    fn from_unicode(s: &Unicode) -> String {
        let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        String::from_utf16_lossy(&s[..end])
    }

    fn zeroed<T>() -> Box<T> {
        // SAFETY: every structure here is plain integers and arrays of them; all zero is valid.
        unsafe { Box::new(std::mem::zeroed()) }
    }

    type Session = *mut c_void;
    type Handle = *mut c_void;

    struct Api {
        create_session: unsafe extern "C" fn(*mut Session) -> i32,
        destroy_session: unsafe extern "C" fn(Session) -> i32,
        load_settings: unsafe extern "C" fn(Session) -> i32,
        save_settings: unsafe extern "C" fn(Session) -> i32,
        find_profile: unsafe extern "C" fn(Session, *const u16, *mut Handle) -> i32,
        create_profile: unsafe extern "C" fn(Session, *mut Profile, *mut Handle) -> i32,
        create_application: unsafe extern "C" fn(Session, Handle, *mut Application) -> i32,
        find_application: unsafe extern "C" fn(Session, *const u16, *mut Handle, *mut Application) -> i32,
        set_setting: unsafe extern "C" fn(Session, Handle, *mut Setting) -> i32,
        get_setting: unsafe extern "C" fn(Session, Handle, u32, *mut Setting) -> i32,
        delete_setting: unsafe extern "C" fn(Session, Handle, u32) -> i32,
        get_profile_info: unsafe extern "C" fn(Session, Handle, *mut Profile) -> i32,
    }

    impl Api {
        fn load() -> Res<Self> {
            use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
            let name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
            // SAFETY: a NUL-terminated name; System32 only, so no nvapi64.dll from elsewhere.
            let module = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
            if module.is_null() {
                return Err(NvError::Failed("no NVIDIA driver (nvapi64.dll is missing)".into()));
            }
            // SAFETY: a NUL-terminated name.
            let query = unsafe { GetProcAddress(module, c"nvapi_QueryInterface".as_ptr().cast()) }
                .ok_or_else(|| NvError::Failed("nvapi64.dll has no nvapi_QueryInterface".into()))?;
            // SAFETY: nvapi_QueryInterface takes the id and returns the function or null.
            let query: unsafe extern "C" fn(u32) -> *mut c_void = unsafe { std::mem::transmute(query) };
            let get = |id: u32, what: &str| -> Res<*mut c_void> {
                let f = unsafe { query(id) };
                if f.is_null() {
                    Err(NvError::Failed(format!("this NVIDIA driver has no {what}")))
                } else {
                    Ok(f)
                }
            };
            // SAFETY: NvAPI_Initialize takes nothing.
            let status = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(get(0x0150_E828, "NvAPI_Initialize")?)() };
            if status != OK {
                return Err(NvError::Failed(format!("NvAPI_Initialize failed ({status}): no NVIDIA card in use?")));
            }
            macro_rules! f {
                ($id:expr, $name:expr) => {
                    // SAFETY: the ids are NVIDIA's (nvapi_interface.h) for these signatures.
                    unsafe { std::mem::transmute(get($id, $name)?) }
                };
            }
            Ok(Self {
                create_session: f!(0x0694_D52E, "NvAPI_DRS_CreateSession"),
                destroy_session: f!(0xDAD9_CFF8, "NvAPI_DRS_DestroySession"),
                load_settings: f!(0x375D_BD6B, "NvAPI_DRS_LoadSettings"),
                save_settings: f!(0xFCBC_7E14, "NvAPI_DRS_SaveSettings"),
                find_profile: f!(0x7E4A_9A0B, "NvAPI_DRS_FindProfileByName"),
                create_profile: f!(0xCC17_6068, "NvAPI_DRS_CreateProfile"),
                create_application: f!(0x4347_A9DE, "NvAPI_DRS_CreateApplication"),
                find_application: f!(0xEEE5_66B2, "NvAPI_DRS_FindApplicationByName"),
                set_setting: f!(0x577D_D202, "NvAPI_DRS_SetSetting"),
                get_setting: f!(0x73BF_8338, "NvAPI_DRS_GetSetting"),
                delete_setting: f!(0xE4A2_6362, "NvAPI_DRS_DeleteProfileSetting"),
                get_profile_info: f!(0x61CD_6FD6, "NvAPI_DRS_GetProfileInfo"),
            })
        }
    }

    struct Drs {
        api: Api,
        session: Session,
    }

    impl Drs {
        fn open() -> Res<Self> {
            let api = Api::load()?;
            let mut session: Session = std::ptr::null_mut();
            let status = unsafe { (api.create_session)(&mut session) };
            if status != OK {
                return Err(fail("NvAPI_DRS_CreateSession", status));
            }
            let drs = Self { api, session };
            let status = unsafe { (drs.api.load_settings)(drs.session) };
            if status != OK {
                return Err(fail("NvAPI_DRS_LoadSettings", status));
            }
            Ok(drs)
        }

        fn find_profile(&self, name: &str) -> Res<Option<Handle>> {
            let name = unicode(name);
            let mut h: Handle = std::ptr::null_mut();
            match unsafe { (self.api.find_profile)(self.session, name.as_ptr(), &mut h) } {
                OK => Ok(Some(h)),
                PROFILE_NOT_FOUND => Ok(None),
                s => Err(fail("NvAPI_DRS_FindProfileByName", s)),
            }
        }

        fn profile_of(&self, exe: &str) -> Res<Option<(Handle, String)>> {
            let name = unicode(exe);
            let mut h: Handle = std::ptr::null_mut();
            let mut app = zeroed::<Application>();
            app.version = version::<Application>(1);
            match unsafe { (self.api.find_application)(self.session, name.as_ptr(), &mut h, &mut *app) } {
                OK => Ok(Some((h, self.profile_name(h)?))),
                EXECUTABLE_NOT_FOUND => Ok(None),
                s => Err(fail("NvAPI_DRS_FindApplicationByName", s)),
            }
        }

        fn profile_name(&self, h: Handle) -> Res<String> {
            let mut info = zeroed::<Profile>();
            info.version = version::<Profile>(1);
            let s = unsafe { (self.api.get_profile_info)(self.session, h, &mut *info) };
            if s != OK {
                return Err(fail("NvAPI_DRS_GetProfileInfo", s));
            }
            Ok(from_unicode(&info.name))
        }

        /// The value and where it comes from (0: the profile itself), or None if unset.
        fn get(&self, p: Handle, id: u32) -> Res<Option<(u32, u32)>> {
            let mut s = zeroed::<Setting>();
            s.version = version::<Setting>(1);
            match unsafe { (self.api.get_setting)(self.session, p, id, &mut *s) } {
                OK => Ok(Some((u32::from_le_bytes(s.current[..4].try_into().unwrap()), s.location))),
                SETTING_NOT_FOUND => Ok(None),
                st => Err(fail("NvAPI_DRS_GetSetting", st)),
            }
        }

        /// The value only if the profile sets it itself.
        fn own(&self, p: Handle, id: u32) -> Res<Option<u32>> {
            Ok(self.get(p, id)?.filter(|&(_, loc)| loc == IN_PROFILE).map(|(v, _)| v))
        }

        fn set(&self, p: Handle, id: u32, value: u32) -> Res<()> {
            let mut s = zeroed::<Setting>();
            s.version = version::<Setting>(1);
            s.id = id;
            s.kind = 0; // NVDRS_DWORD_TYPE
            s.current[..4].copy_from_slice(&value.to_le_bytes());
            match unsafe { (self.api.set_setting)(self.session, p, &mut *s) } {
                OK => Ok(()),
                st => Err(fail("NvAPI_DRS_SetSetting", st)),
            }
        }

        fn delete(&self, p: Handle, id: u32) -> Res<bool> {
            match unsafe { (self.api.delete_setting)(self.session, p, id) } {
                OK => Ok(true),
                SETTING_NOT_FOUND => Ok(false),
                st => Err(fail("NvAPI_DRS_DeleteProfileSetting", st)),
            }
        }

        fn create_profile(&self, name: &str) -> Res<Handle> {
            let mut p = zeroed::<Profile>();
            p.version = version::<Profile>(1);
            p.name = *unicode(name);
            let mut h: Handle = std::ptr::null_mut();
            match unsafe { (self.api.create_profile)(self.session, &mut *p, &mut h) } {
                OK => Ok(h),
                s => Err(fail("NvAPI_DRS_CreateProfile", s)),
            }
        }

        fn add_app(&self, p: Handle, exe: &str) -> Res<()> {
            let mut app = zeroed::<Application>();
            app.version = version::<Application>(1);
            app.app_name = *unicode(exe);
            app.friendly_name = *unicode(exe);
            match unsafe { (self.api.create_application)(self.session, p, &mut *app) } {
                OK => Ok(()),
                s => Err(fail("NvAPI_DRS_CreateApplication", s)),
            }
        }

        fn save(&self) -> Res<()> {
            match unsafe { (self.api.save_settings)(self.session) } {
                OK => Ok(()),
                s => Err(fail("NvAPI_DRS_SaveSettings", s)),
            }
        }
    }

    impl Drop for Drs {
        fn drop(&mut self) {
            unsafe { (self.api.destroy_session)(self.session) };
        }
    }

    /// The first program's settings; None without an NVIDIA driver.
    pub fn status(t: &Target) -> Result<Option<Status>, String> {
        let drs = match Drs::open() {
            Ok(d) => d,
            Err(NvError::Failed(s)) if s.contains("nvapi64.dll") => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let r = (|| -> Res<Status> {
            let ours_exists = drs.find_profile(&t.profile)?.is_some();
            Ok(match drs.profile_of(t.exe())? {
                None => Status { profile: None, heap: None, gsync: super::Gsync::Driver, vrr: (None, None), ours_exists },
                Some((h, name)) => {
                    let vrr = (drs.own(h, VRR_MODE)?, drs.own(h, VRR_APP_OVERRIDE)?);
                    Status {
                        profile: Some(name),
                        // Any location counts for the heap, as in larp.exe nv-profile.
                        heap: drs.get(h, HEAP)?.map(|(v, _)| v),
                        gsync: gsync_of(vrr.0, vrr.1),
                        vrr,
                        ours_exists,
                    }
                }
            })
        })();
        r.map(Some).map_err(|e| e.to_string())
    }

    /// Sets the change in the profile of each program: the one that holds it, else `t.profile`.
    pub fn apply(c: Change, t: &Target) -> Res<Vec<String>> {
        let drs = Drs::open()?;
        let mut out = Vec::new();
        let mut done: Vec<String> = Vec::new();
        for exe in &t.exes {
            let (target, name) = match drs.profile_of(exe)? {
                Some(x) => x,
                None => {
                    let h = match drs.find_profile(&t.profile)? {
                        Some(h) => h,
                        None => {
                            out.push(format!("Created the profile \"{}\"", t.profile));
                            drs.create_profile(&t.profile)?
                        }
                    };
                    drs.add_app(h, exe)?;
                    out.push(format!("Added {exe} to \"{}\"", t.profile));
                    (h, t.profile.clone())
                }
            };
            // Programs in one profile share its settings: set them once.
            if done.contains(&name) {
                continue;
            }
            done.push(name.clone());
            if let Some(mb) = c.heap_mb {
                drs.set(target, HEAP, mb << 20)?;
                out.push(format!("Shader heap in \"{name}\": {mb} MiB"));
            }
            match c.gsync_off {
                Some(true) => {
                    drs.set(target, VRR_MODE, 0)?;
                    drs.set(target, VRR_APP_OVERRIDE, 1)?;
                    out.push(format!("G-SYNC in \"{name}\": off"));
                }
                Some(false) => {
                    drs.delete(target, VRR_MODE)?;
                    drs.delete(target, VRR_APP_OVERRIDE)?;
                    out.push(format!("G-SYNC in \"{name}\": back to the driver's global setting"));
                }
                None => {}
            }
        }
        drs.save()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gsync() {
        assert_eq!(gsync_of(None, None), Gsync::Driver);
        assert_eq!(gsync_of(Some(0), None), Gsync::Off);
        assert_eq!(gsync_of(None, Some(1)), Gsync::Off);
        assert_eq!(gsync_of(Some(2), Some(0)), Gsync::On);
    }

    #[test]
    fn elevated_args_round_trip() {
        let c = Change { heap_mb: Some(2048), gsync_off: Some(true) };
        let t = Target::new("Larp (shader heap)", &["larp.exe", "larp-znver5.exe"]);
        let a = args_of(c, &t, r"C:\Users\Player One\AppData\Local\Temp\x.txt");
        assert_eq!(a[0], ELEVATED_ARG);
        let (back, t2, out) = parse_args(&a[1..]).unwrap();
        assert_eq!((back, t2), (c, t));
        assert!(out.ends_with("x.txt"));
        assert!(parse_args(&["profile=x".into(), r"exe=C:\x\larp.exe".into(), "out=o".into()]).is_err());
        assert!(parse_args(&["exe=larp.exe".into(), "out=o".into()]).is_err());
        assert_eq!(quote(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote("heap=2048"), "heap=2048");
    }

    #[test]
    fn recommends_by_memory() {
        assert_eq!(recommended_mb(Some(16 << 30)), 2048);
        assert_eq!(recommended_mb(Some(8 << 30)), 1024);
        assert_eq!(recommended_mb(None), 1024);
    }
}
