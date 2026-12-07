#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Contraseña incorrecta. Si la olvidaste o cambiaste de equipo, usá el código de recuperación.")]
    BadPassphrase,
    #[error("datos alterados o clave incorrecta")]
    Decrypt,
    #[error("firma inválida")]
    BadSignature,
    #[error("remitente desconocido")]
    UnknownSender,
    #[error("mensaje ya procesado")]
    Replay,
    #[error("todavía no se puede procesar (faltan datos previos)")]
    Deferred,
    #[error("faltan fragmentos o un corte anterior para dividir la sesión")]
    SplitPending,
    #[error("la contraseña debe tener al menos 10 caracteres")]
    WeakPassphrase,
    #[error("código inválido")]
    InvalidCode,
    #[error("no encontrado: {0}")]
    NotFound(&'static str),
    #[error("ya existe una bóveda en esa ubicación")]
    AlreadyExists,
    #[error("formato inválido: {0}")]
    Format(String),
    #[error("no autorizado: {0}")]
    Forbidden(&'static str),
    #[error("base de datos: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("aleatoriedad del sistema no disponible")]
    Rng,
}

impl Error {
    /// Vale la pena reintentar: el sobre llegó antes que lo que necesita (`Deferred`) o falló algo
    /// de este equipo (la base de datos, la aleatoriedad del sistema), no el mensaje en sí.
    pub fn is_transient(&self) -> bool {
        matches!(self, Error::Deferred | Error::SplitPending | Error::Db(_) | Error::Rng)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Format(e.to_string())
    }
}

impl From<postcard::Error> for Error {
    fn from(e: postcard::Error) -> Self {
        Error::Format(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
