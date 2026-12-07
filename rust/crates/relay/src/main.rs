//! escriba-relay [--addr 127.0.0.1:8787] [--db ruta.db] [--trust-proxy]
//! Sin --db guarda en memoria (se pierde al reiniciar). --trust-proxy toma la IP del
//! cliente de X-Forwarded-For (solo detrás de un proxy TLS propio).

use std::path::PathBuf;

use escriba_relay::server::{Config, Relay, serve};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let mut addr = std::env::var("ESCRIBA_RELAY_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".into());
    let mut db: Option<PathBuf> = std::env::var("ESCRIBA_RELAY_DB").ok().map(PathBuf::from);
    let mut cfg = Config::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--addr" => addr = args.next().expect("--addr requiere valor"),
            "--db" => db = args.next().map(PathBuf::from),
            "--trust-proxy" => cfg.trust_proxy = true,
            "-h" | "--help" => {
                println!("escriba-relay [--addr 127.0.0.1:8787] [--db ruta.db]");
                return Ok(());
            }
            other => panic!("argumento desconocido: {other}"),
        }
    }
    let relay = Relay::open(db.as_deref(), cfg).expect("abrir base del relay");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!(
        "escriba-relay escuchando en http://{} ({})",
        listener.local_addr()?,
        db.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "en memoria".into())
    );
    serve(listener, relay).await
}
