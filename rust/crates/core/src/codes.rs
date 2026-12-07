//! Códigos legibles por humanos: invitaciones, recuperación y números de seguridad.
//! Alfabeto Crockford base32 (sin I, L, O, U para evitar confusiones al dictar).

use crate::{Error, Result, crypto};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Genera `n` símbolos aleatorios uniformes (5 bits de entropía cada uno).
pub fn random_symbols(n: usize) -> Result<String> {
    let mut bytes = vec![0u8; n];
    crypto::fill_random(&mut bytes)?;
    // 256 es múltiplo de 32 => `b & 31` es uniforme.
    Ok(bytes.iter().map(|b| ALPHABET[(b & 31) as usize] as char).collect())
}

/// Normaliza lo que tipea una persona: mayúsculas, sin guiones/espacios,
/// O→0, I/L→1. Devuelve error si queda algún carácter fuera del alfabeto
/// o si el largo no es el esperado.
pub fn normalize(input: &str, expected_len: usize) -> Result<String> {
    let mut out = String::with_capacity(expected_len);
    for c in input.chars() {
        let c = match c.to_ascii_uppercase() {
            '-' | ' ' | '\t' | '\n' => continue,
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        if !ALPHABET.contains(&(c as u8)) || !c.is_ascii() {
            return Err(Error::InvalidCode);
        }
        out.push(c);
    }
    if out.len() != expected_len {
        return Err(Error::InvalidCode);
    }
    Ok(out)
}

/// Agrupa en bloques de 5 separados por guiones: `ABCDE-FGHJK-...`.
pub fn group(code: &str) -> String {
    code.as_bytes()
        .chunks(5)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("-")
}

/// Número de seguridad simétrico entre dos identidades (igual en ambos lados).
/// 6 grupos de 5 dígitos (~100 bits), estilo Signal, para verificar en voz alta.
pub fn safety_number(fp_a: &[u8; 32], fp_b: &[u8; 32]) -> String {
    let (lo, hi) = if fp_a <= fp_b { (fp_a, fp_b) } else { (fp_b, fp_a) };
    let h = crypto::sha256(&[b"escriba/v1/safety-number", lo, hi]);
    h[..30]
        .chunks(5)
        .map(|c| {
            let v = c.iter().fold(0u64, |acc, b| (acc << 8) | *b as u64);
            format!("{:05}", v % 100_000)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_accepts_human_typos() {
        let code = "ab0de-fg1hk";
        assert_eq!(normalize(code, 10).unwrap(), "AB0DEFG1HK");
        assert_eq!(normalize("abode fgihk", 10).unwrap(), "AB0DEFG1HK");
        assert!(normalize("ABCDEFGHJU", 10).is_err()); // U no existe
        assert!(normalize("ABC", 10).is_err());
    }

    #[test]
    fn safety_number_is_symmetric() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        assert_eq!(safety_number(&a, &b), safety_number(&b, &a));
        assert_eq!(safety_number(&a, &b).split(' ').count(), 6);
    }

    #[test]
    fn random_symbols_use_alphabet() {
        let s = random_symbols(200).unwrap();
        assert!(s.bytes().all(|c| ALPHABET.contains(&c)));
    }
}
