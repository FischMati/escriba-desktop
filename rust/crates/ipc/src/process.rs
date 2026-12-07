//! Lanzar workers como procesos hijos aislados de la red.
//!
//! - macOS: `sandbox-exec` con un perfil que niega toda la red y la escritura en carpetas
//!   de usuario.
//! - Windows: AppContainer sin "capabilities" (sin red, ni siquiera loopback), que solo puede
//!   leer la carpeta del binario y las carpetas que se le pasan (los modelos).
//!
//! En Windows y macOS, si el aislamiento no se puede establecer el worker **no se lanza**: el
//! audio y el texto nunca terminan en un proceso con red. `ESCRIBA_NO_SANDBOX` lo desactiva a
//! propósito (bajo responsabilidad de quien lo define); entonces `sandboxed` queda en `false` y
//! la app lo muestra en Ajustes. En otras plataformas (solo desarrollo) no hay aislamiento.

use std::{
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use serde::{Serialize, de::DeserializeOwned};

pub const SANDBOX_PROFILE: &str =
    "(version 1)(allow default)(deny network*)(deny file-write* (subpath \"/Users\") (subpath \"/Volumes\"))";

pub type WorkerStdin = Box<dyn Write + Send>;
pub type WorkerStdout = BufReader<Box<dyn Read + Send>>;

/// `true` si se pidió a propósito correr los workers sin aislamiento (`ESCRIBA_NO_SANDBOX`).
pub fn sandbox_disabled() -> bool {
    std::env::var_os("ESCRIBA_NO_SANDBOX").is_some()
}

/// Si los workers corren aislados en esta plataforma. Es la regla de `Worker::spawn` y la que
/// muestra Ajustes: sin aislamiento posible no se lanzan, así que vale antes del primero.
pub fn sandbox_expected() -> bool {
    !sandbox_disabled() && cfg!(any(windows, target_os = "macos"))
}

const MAC_SANDBOX: &str = "/usr/bin/sandbox-exec";

/// Por qué no se puede aislar un worker en este equipo, si se sabe antes de lanzarlo (en
/// Windows recién se sabe al crear el AppContainer).
pub fn sandbox_unavailable() -> Option<String> {
    (sandbox_expected() && cfg!(target_os = "macos") && !Path::new(MAC_SANDBOX).exists()).then(|| {
        format!("No se encontró {MAC_SANDBOX} para aislar el proceso de IA; por seguridad no se ejecuta sin aislamiento")
    })
}

/// Proceso hijo: lanzado con `std::process` o dentro de un AppContainer.
pub enum ChildProc {
    Std(Child),
    #[cfg(windows)]
    Win(crate::win_sandbox::WinChild),
}

impl ChildProc {
    pub fn id(&self) -> u32 {
        match self {
            ChildProc::Std(c) => c.id(),
            #[cfg(windows)]
            ChildProc::Win(c) => c.id(),
        }
    }

    pub fn kill(&mut self) -> io::Result<()> {
        match self {
            ChildProc::Std(c) => c.kill(),
            #[cfg(windows)]
            ChildProc::Win(c) => c.kill(),
        }
    }

    pub fn wait(&mut self) -> io::Result<()> {
        match self {
            ChildProc::Std(c) => c.wait().map(|_| ()),
            #[cfg(windows)]
            ChildProc::Win(c) => c.wait(),
        }
    }
}

pub struct Worker {
    child: Option<ChildProc>,
    stdin: Option<WorkerStdin>,
    stdout: Option<WorkerStdout>,
    pub sandboxed: bool,
}

impl Worker {
    /// `readable`: carpetas que el worker necesita leer (p. ej. la de modelos).
    pub fn spawn(binary: &Path, args: &[&str], readable: &[&Path]) -> io::Result<Self> {
        let sandboxed = sandbox_expected();

        #[cfg(windows)]
        if sandboxed {
            // Sin AppContainer no hay worker: correrlo sin aislamiento le daría red y acceso a los
            // archivos del usuario sin que nadie se entere.
            let (child, stdin, stdout) = crate::win_sandbox::spawn(binary, args, readable).map_err(|e| {
                io::Error::other(format!(
                    "No se pudo aislar el proceso de IA en un AppContainer ({e}); por seguridad no se ejecuta sin aislamiento"
                ))
            })?;
            return Ok(Worker {
                child: Some(ChildProc::Win(child)),
                stdin: Some(Box::new(stdin)),
                stdout: Some(BufReader::new(Box::new(stdout))),
                sandboxed: true,
            });
        }
        #[cfg(not(windows))]
        let _ = readable;

        if let Some(why) = sandbox_unavailable() {
            return Err(io::Error::other(why));
        }
        // Con aislamiento solo llega acá macOS: Windows ya volvió con su AppContainer.
        let mut cmd = if sandboxed {
            let mut c = Command::new(MAC_SANDBOX);
            c.arg("-p").arg(SANDBOX_PROFILE).arg(binary);
            c
        } else {
            Command::new(binary)
        };
        cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            // Sin ventana de consola al lanzarlo desde la app gráfica.
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| io::Error::other("sin stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("sin stdout"))?;
        Ok(Worker {
            child: Some(ChildProc::Std(child)),
            stdin: Some(Box::new(stdin)),
            stdout: Some(BufReader::new(Box::new(stdout))),
            sandboxed,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }

    pub fn send<T: Serialize>(&mut self, msg: &T) -> io::Result<()> {
        super::write_frame(self.stdin.as_mut().expect("stdin"), msg)
    }

    pub fn recv<T: DeserializeOwned>(&mut self) -> io::Result<T> {
        super::read_frame(self.stdout.as_mut().expect("stdout"))?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "el worker terminó inesperadamente"))
    }

    /// Separa los extremos para poder escribir (p. ej. `Cancel`) mientras otro hilo lee.
    /// Quien recibe el proceso pasa a ser responsable de terminarlo.
    pub fn into_parts(mut self) -> (WorkerStdin, WorkerStdout, ChildProc) {
        (
            self.stdin.take().expect("stdin"),
            self.stdout.take().expect("stdout"),
            self.child.take().expect("child"),
        )
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Busca el binario del worker: `ESCRIBA_WORKERS_DIR`, junto al ejecutable, o en
/// `target/{release,debug}` durante el desarrollo.
pub fn find_worker(name: &str) -> Option<PathBuf> {
    find_worker_in(name, std::env::var_os("ESCRIBA_WORKERS_DIR").map(PathBuf::from))
}

fn find_worker_in(name: &str, workers_dir: Option<PathBuf>) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = workers_dir {
        dirs.push(d);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.to_path_buf());
        dirs.push(dir.join("../release"));
        dirs.push(dir.join("../debug"));
    }
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

/// Intenta abrir una conexión TCP saliente. Usado por `escriba-dev sandbox-check`, que
/// la ejecuta dentro del sandbox para comprobar que la red está bloqueada.
pub fn probe_network() -> Result<(), String> {
    let addr = std::net::SocketAddr::from(([1, 1, 1, 1], 443));
    std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(5))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// En Windows los workers son `.exe`; la búsqueda agrega el sufijo de la plataforma.
    #[test]
    fn find_worker_uses_platform_suffix() {
        let dir = std::env::temp_dir().join(format!("escriba-workers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("escriba-asr-worker{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&file, b"").unwrap();
        assert_eq!(find_worker_in("escriba-asr-worker", Some(dir.clone())), Some(file));
        assert_eq!(find_worker_in("escriba-llm-worker", Some(dir.clone())), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
