//! Workers dentro de un AppContainer de Windows.
//!
//! Un AppContainer sin "capabilities" no tiene red (ni siquiera loopback) y no puede leer ni
//! escribir los archivos del usuario: solo lo que se le otorga explícitamente. Acá se le da
//! lectura a la carpeta del binario (DLLs) y a la de modelos. stdin/stdout son pipes
//! heredados de forma explícita (PROC_THREAD_ATTRIBUTE_HANDLE_LIST), nada más se hereda.

use std::{
    collections::HashSet,
    ffi::{OsStr, c_void},
    fs::File,
    io,
    mem::{size_of, size_of_val, zeroed},
    os::windows::{
        ffi::OsStrExt,
        io::{FromRawHandle, RawHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::Mutex,
};

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GENERIC_EXECUTE, GENERIC_READ, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL,
        INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation, WAIT_FAILED,
    },
    Security::{
        ACL,
        Authorization::{
            EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT,
            SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
        },
        DACL_SECURITY_INFORMATION, FreeSid,
        Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName},
        PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    },
    Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
    System::{
        Pipes::CreatePipe,
        Threading::{
            CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
            TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

const PROFILE: &str = "escriba.ia";
/// HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)
const HR_ALREADY_EXISTS: i32 = 0x800700B7u32 as i32;

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn os_error(what: &str) -> io::Error {
    let e = io::Error::last_os_error();
    io::Error::new(e.kind(), format!("{what}: {e}"))
}

fn win32_error(what: &str, code: u32) -> io::Error {
    let e = io::Error::from_raw_os_error(code as i32);
    io::Error::new(e.kind(), format!("{what}: {e}"))
}

/// Proceso hijo creado con CreateProcessW.
pub struct WinChild {
    process: HANDLE,
    pid: u32,
}

// El HANDLE de proceso se puede usar desde cualquier hilo.
unsafe impl Send for WinChild {}

impl WinChild {
    pub fn id(&self) -> u32 {
        self.pid
    }

    pub fn kill(&mut self) -> io::Result<()> {
        if unsafe { TerminateProcess(self.process, 1) } == 0 {
            return Err(os_error("TerminateProcess"));
        }
        Ok(())
    }

    pub fn wait(&mut self) -> io::Result<()> {
        if unsafe { WaitForSingleObject(self.process, INFINITE) } == WAIT_FAILED {
            return Err(os_error("WaitForSingleObject"));
        }
        Ok(())
    }
}

impl Drop for WinChild {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.process) };
    }
}

struct Handle(HANDLE);

impl Handle {
    fn into_raw(mut self) -> HANDLE {
        std::mem::replace(&mut self.0, null_mut())
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct Sid(PSID);

impl Drop for Sid {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { FreeSid(self.0) };
        }
    }
}

struct AttributeList {
    _buf: Vec<usize>,
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

fn container_sid() -> io::Result<Sid> {
    let name = wide(PROFILE);
    let display = wide("Escriba IA");
    let description = wide("Modelos de IA de Escriba, sin acceso a la red");
    let mut sid: PSID = null_mut();
    let hr = unsafe { CreateAppContainerProfile(name.as_ptr(), display.as_ptr(), description.as_ptr(), null(), 0, &mut sid) };
    if hr >= 0 {
        return Ok(Sid(sid));
    }
    if hr != HR_ALREADY_EXISTS {
        return Err(io::Error::other(format!("CreateAppContainerProfile: 0x{:08x}", hr as u32)));
    }
    let hr = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
    if hr < 0 {
        return Err(io::Error::other(format!("DeriveAppContainerSidFromAppContainerName: 0x{:08x}", hr as u32)));
    }
    Ok(Sid(sid))
}

/// Carpetas ya habilitadas en este proceso (evita reescribir la ACL en cada lanzamiento).
static GRANTED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// Da lectura y ejecución (heredables) sobre `dir` al AppContainer.
fn grant_read(dir: &Path, sid: PSID) -> io::Result<()> {
    let dir = std::path::absolute(dir)?;
    let mut granted = GRANTED.lock().unwrap_or_else(|e| e.into_inner());
    let set = granted.get_or_insert_with(HashSet::new);
    if set.contains(&dir) {
        return Ok(());
    }
    let name = wide(&dir);
    let mut old_dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    let r = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old_dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if r != 0 {
        return Err(win32_error("GetNamedSecurityInfoW", r));
    }
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: GENERIC_READ | GENERIC_EXECUTE,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: sid as *mut u16,
        },
    };
    let mut new_dacl: *mut ACL = null_mut();
    let r = unsafe { SetEntriesInAclW(1, &access, old_dacl, &mut new_dacl) };
    // `old_dacl` apunta dentro de `descriptor`: liberar recién después de SetEntriesInAclW.
    unsafe { LocalFree(descriptor as HLOCAL) };
    if r != 0 {
        return Err(win32_error("SetEntriesInAclW", r));
    }
    let r = unsafe {
        SetNamedSecurityInfoW(name.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), new_dacl, null())
    };
    unsafe { LocalFree(new_dacl as HLOCAL) };
    if r != 0 {
        return Err(win32_error("SetNamedSecurityInfoW", r));
    }
    set.insert(dir);
    Ok(())
}

fn inheritable_pipe() -> io::Result<(Handle, Handle)> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let (mut read, mut write): (HANDLE, HANDLE) = (null_mut(), null_mut());
    if unsafe { CreatePipe(&mut read, &mut write, &sa, 0) } == 0 {
        return Err(os_error("CreatePipe"));
    }
    Ok((Handle(read), Handle(write)))
}

fn not_inheritable(h: &Handle) -> io::Result<()> {
    if unsafe { SetHandleInformation(h.0, HANDLE_FLAG_INHERIT, 0) } == 0 {
        return Err(os_error("SetHandleInformation"));
    }
    Ok(())
}

/// Comillas según las reglas de CommandLineToArgvW.
fn push_quoted(out: &mut String, arg: &str) {
    out.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        let n = if c == '"' { backslashes * 2 + 1 } else { backslashes };
        out.extend(std::iter::repeat_n('\\', n));
        backslashes = 0;
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
}

fn attribute_list(count: u32) -> io::Result<AttributeList> {
    let mut size = 0usize;
    unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
    // Vec<usize> garantiza la alineación de puntero que pide la API.
    let mut buf = vec![0usize; size.div_ceil(size_of::<usize>())];
    let list = buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    if unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut size) } == 0 {
        return Err(os_error("InitializeProcThreadAttributeList"));
    }
    Ok(AttributeList { _buf: buf, list })
}

/// Lanza `binary` dentro del AppContainer. Devuelve el proceso y sus stdin/stdout.
pub fn spawn(binary: &Path, args: &[&str], readable: &[&Path]) -> io::Result<(WinChild, File, File)> {
    let binary = std::path::absolute(binary)?;
    let exe_dir = binary
        .parent()
        .ok_or_else(|| io::Error::other("ruta del worker sin carpeta"))?
        .to_path_buf();
    let sid = container_sid()?;
    grant_read(&exe_dir, sid.0)?;
    for dir in readable {
        grant_read(dir, sid.0)?;
    }

    let (child_stdin, parent_stdin) = inheritable_pipe()?;
    let (parent_stdout, child_stdout) = inheritable_pipe()?;
    not_inheritable(&parent_stdin)?;
    not_inheritable(&parent_stdout)?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let nul_name = wide("NUL");
    let nul = Handle(unsafe {
        CreateFileW(nul_name.as_ptr(), GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, &sa, OPEN_EXISTING, 0, null_mut())
    });
    if nul.0 == INVALID_HANDLE_VALUE {
        return Err(os_error("CreateFileW(NUL)"));
    }

    // AppContainer sin capabilities + herencia restringida a estos tres handles.
    let attrs = attribute_list(2)?;
    let caps = SECURITY_CAPABILITIES {
        AppContainerSid: sid.0,
        Capabilities: null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    if unsafe {
        UpdateProcThreadAttribute(
            attrs.list,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            &caps as *const SECURITY_CAPABILITIES as *const c_void,
            size_of::<SECURITY_CAPABILITIES>(),
            null_mut(),
            null(),
        )
    } == 0
    {
        return Err(os_error("UpdateProcThreadAttribute(SECURITY_CAPABILITIES)"));
    }
    let inherited: [HANDLE; 3] = [child_stdin.0, child_stdout.0, nul.0];
    if unsafe {
        UpdateProcThreadAttribute(
            attrs.list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            inherited.as_ptr() as *const c_void,
            size_of_val(&inherited),
            null_mut(),
            null(),
        )
    } == 0
    {
        return Err(os_error("UpdateProcThreadAttribute(HANDLE_LIST)"));
    }

    let mut si: STARTUPINFOEXW = unsafe { zeroed() };
    si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = child_stdin.0;
    si.StartupInfo.hStdOutput = child_stdout.0;
    si.StartupInfo.hStdError = nul.0;
    si.lpAttributeList = attrs.list;

    let mut line = String::new();
    push_quoted(&mut line, &binary.to_string_lossy());
    for a in args {
        line.push(' ');
        push_quoted(&mut line, a);
    }
    let mut command_line = wide(line);
    let cwd = wide(&exe_dir);
    let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };
    let ok = unsafe {
        CreateProcessW(
            null(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
            null(),
            cwd.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(os_error("CreateProcessW (AppContainer)"));
    }
    unsafe { CloseHandle(pi.hThread) };
    let child = WinChild {
        process: pi.hProcess,
        pid: pi.dwProcessId,
    };
    // El hijo ya tiene sus copias; cerramos las nuestras para recibir EOF cuando termine.
    drop((child_stdin, child_stdout, nul, attrs));
    let stdin = unsafe { File::from_raw_handle(parent_stdin.into_raw() as RawHandle) };
    let stdout = unsafe { File::from_raw_handle(parent_stdout.into_raw() as RawHandle) };
    Ok((child, stdin, stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_follows_commandlinetoargvw() {
        let q = |a: &str| {
            let mut s = String::new();
            push_quoted(&mut s, a);
            s
        };
        assert_eq!(q(r"C:\Program Files\Escriba\w.exe"), r#""C:\Program Files\Escriba\w.exe""#);
        assert_eq!(q(r"dir\"), r#""dir\\""#);
        assert_eq!(q(r#"a"b"#), r#""a\"b""#);
    }
}
