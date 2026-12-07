//! Endurecimiento del proceso (best effort). Ninguna de estas medidas reemplaza al
//! cifrado; reducen las vías por las que texto clínico o claves terminan fuera de RAM.

/// Llamar al inicio de cualquier proceso que maneje datos clínicos (app y workers).
pub fn harden_process() {
    disable_core_dumps();
    #[cfg(target_os = "linux")]
    unsafe {
        // Sin volcados y sin ptrace desde otros procesos del mismo usuario.
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
    #[cfg(all(target_os = "macos", not(debug_assertions)))]
    deny_debugger_attach();
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::{
            Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode},
            ErrorReporting::{WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags},
        };
        // Sin diálogos de error y sin el heap (claves, texto) en los reportes de Windows.
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP);
    }
}

fn disable_core_dumps() {
    #[cfg(unix)]
    unsafe {
        let rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        libc::setrlimit(libc::RLIMIT_CORE, &rl);
    }
}

/// En builds de release, impide que un depurador se adjunte al proceso.
#[cfg(all(target_os = "macos", not(debug_assertions)))]
fn deny_debugger_attach() {
    const PT_DENY_ATTACH: libc::c_int = 31;
    unsafe {
        libc::ptrace(PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0);
    }
}

/// Evita que la página con material de clave vaya a swap (best effort).
pub(crate) fn lock_memory(ptr: *const u8, len: usize) {
    #[cfg(unix)]
    unsafe {
        libc::mlock(ptr as *const libc::c_void, len);
    }
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Memory::VirtualLock(ptr as *const core::ffi::c_void, len);
    }
}

pub(crate) fn unlock_memory(ptr: *const u8, len: usize) {
    #[cfg(unix)]
    unsafe {
        libc::munlock(ptr as *const libc::c_void, len);
    }
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Memory::VirtualUnlock(ptr as *const core::ffi::c_void, len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Debe poder llamarse (incluso varias veces) sin fallar en ninguna plataforma:
    /// en Windows ejercita SetErrorMode, WerSetFlags y VirtualLock/VirtualUnlock.
    #[test]
    fn harden_and_memory_lock_are_safe() {
        harden_process();
        harden_process();
        let buf = vec![0u8; 4096];
        lock_memory(buf.as_ptr(), buf.len());
        unlock_memory(buf.as_ptr(), buf.len());
        // SecretKey usa lock/unlock al crearse y al soltarse.
        let k = crate::crypto::SecretKey::random().unwrap();
        drop(k);
    }
}
