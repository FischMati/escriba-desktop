//! Aislamiento de los workers, probado con un proceso real: este mismo ejecutable se lanza
//! a sí mismo como "hijo" dentro del sandbox (AppContainer en Windows, sandbox-exec en macOS)
//! y reporta por stdout qué pudo hacer. Sin harness de libtest para que stdout sea solo nuestro.

use std::{io::Write, path::Path};

use escriba_ipc::{process::{Worker, probe_network}, write_frame};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--child-net") => child(&match probe_network() {
            Ok(()) => "conectado".to_string(),
            Err(e) => format!("bloqueado: {e}"),
        }),
        Some("--child-read") => child(&match std::fs::read(&args[2]) {
            Ok(b) => format!("leido:{}", b.len()),
            Err(e) => format!("denegado: {e}"),
        }),
        _ => parent(),
    }
}

fn child(result: &str) {
    let mut out = std::io::stdout();
    write_frame(&mut out, &result.to_string()).expect("escribir trama");
    out.flush().ok();
}

fn spawn_child(args: &[&str], readable: &[&Path]) -> (bool, String) {
    let exe = std::env::current_exe().unwrap();
    let mut w = Worker::spawn(&exe, args, readable).expect("lanzar el hijo");
    let result: String = w.recv().expect("respuesta del hijo");
    (w.sandboxed, result)
}

fn parent() {
    let isolated = cfg!(any(windows, target_os = "macos"));

    // 1. El hijo arranca, responde por el canal y hereda el aislamiento de la plataforma.
    let (sandboxed, net) = spawn_child(&["--child-net"], &[]);
    println!("sandbox={sandboxed} red desde adentro: {net}");
    assert_eq!(sandboxed, isolated, "el aislamiento debe estar activo en Windows y macOS");

    // 2. Sin red adentro (solo tiene sentido si el equipo sí tiene red).
    if isolated {
        match probe_network() {
            Ok(()) => assert!(net.starts_with("bloqueado"), "el worker pudo abrir una conexión: {net}"),
            Err(e) => println!("(sin red en este equipo, no se puede comprobar el bloqueo: {e})"),
        }
    }

    // 3. Solo lee las carpetas que se le otorgan (AppContainer); el resto del perfil, no.
    let base = std::env::temp_dir().join(format!("escriba-sandbox-{}", std::process::id()));
    let allowed = base.join("permitida");
    let denied = base.join("denegada");
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::create_dir_all(&denied).unwrap();
    std::fs::write(allowed.join("modelo.bin"), b"abc").unwrap();
    std::fs::write(denied.join("secreto.txt"), b"xyz").unwrap();
    let (_, ok) = spawn_child(&["--child-read", &allowed.join("modelo.bin").to_string_lossy()], &[&allowed]);
    assert_eq!(ok, "leido:3", "debe poder leer la carpeta de modelos otorgada");
    let (_, other) = spawn_child(&["--child-read", &denied.join("secreto.txt").to_string_lossy()], &[&allowed]);
    println!("lectura fuera de lo otorgado: {other}");
    if cfg!(windows) {
        assert!(other.starts_with("denegado"), "el AppContainer no debe leer archivos no otorgados: {other}");
    }
    let _ = std::fs::remove_dir_all(&base);
    println!("ok");
}
