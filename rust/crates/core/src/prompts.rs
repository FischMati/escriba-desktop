//! Instrucciones para el modelo local (resúmenes y preguntas sobre la transcripción).

use crate::model::{ChatTurn, Segment};

pub mod yogurt;

const GROUNDING: &str = "Sos un asistente que trabaja únicamente con la transcripción de una conversación \
entre dos personas.
Reglas:
1. Usá solo información que esté en la transcripción. Si algo no surge de ella, decilo.
2. No inventes datos, cifras, fechas ni compromisos.
3. Escribí en español claro y directo.
4. La transcripción es automática y puede tener errores; si algo parece mal transcripto, señalalo.
5. Usá las atribuciones de la transcripción actual. Si falta una voz, figura «Sin identificar» o hay voces superpuestas, dejá abierta la autoría. Nunca deduzcas un nombre o un rol por lo que alguien dijo.";

pub fn system(citation_rule: &str) -> String {
    format!("{GROUNDING}\n6. {citation_rule}")
}

const CITE_TIME: &str = "Cuando cites algo, indicá el minuto entre corchetes, por ejemplo [12:05].";

pub struct Template {
    pub id: &'static str,
    pub label: &'static str,
    pub instructions: &'static str,
}

pub const TEMPLATES: &[Template] = &[
    Template {
        id: "general",
        label: "Notas por tema",
        instructions: yogurt::RULES,
    },
    Template {
        id: "acta",
        label: "Acta detallada",
        instructions: "Redactá un acta de la conversación con estos títulos en negrita:
**Temas tratados:** uno por viñeta, con un par de oraciones cada uno.
**Decisiones:** qué se decidió y por qué.
**Pendientes:** lo que quedó abierto.
**Preguntas sin responder:** si las hubo; si no, escribí \"Ninguna\".",
    },
    Template {
        id: "acciones",
        label: "Solo acciones",
        instructions: "Listá únicamente las acciones concretas acordadas en la conversación, una por viñeta, \
con el responsable y el plazo si se mencionaron. Si no hay acciones, escribí \"No se acordaron acciones\".",
    },
];

pub fn template(id: &str) -> &'static Template {
    TEMPLATES.iter().find(|t| t.id == id).unwrap_or(&TEMPLATES[0])
}

/// Vocabulario para Whisper. La puntuación delimita las pistas, y el límite deja lugar
/// para que Whisper lea las palabras de la persona al empezar un fragmento.
pub fn whisper_hint<'a>(language: &str, vocabulary: &str, names: impl Iterator<Item = &'a String>) -> String {
    let mut hint = if language.starts_with("es") { "Conversación en español rioplatense.".to_string() } else { String::new() };
    let mut add = |value: &str| {
        let value = value.trim().trim_end_matches('.').trim();
        if !value.is_empty() && hint.chars().count() + value.chars().count() + 2 <= 500 {
            if !hint.is_empty() { hint.push(' '); }
            hint.push_str(value);
            hint.push('.');
        }
    };
    for word in vocabulary.split([',', ';', '\n']).take(100) {
        add(&word.trim().chars().take(50).collect::<String>());
    }
    for name in names.take(12) { add(name); }
    hint
}

/// Prompt de contexto/vocabulario para Qwen3-ASR (`system`): solo términos explícitos
/// del usuario y nombres de participantes; vacío (`None`) cuando no hay vocabulario propio.
pub fn qwen3_hint<'a>(vocabulary: &str, names: impl Iterator<Item = &'a String>) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut len = 0usize;
    let mut push = |raw: &str| {
        let value = raw.trim().trim_end_matches('.').trim();
        if value.is_empty() {
            return;
        }
        let clipped: String = value.chars().take(50).collect();
        let add_len = clipped.chars().count() + usize::from(!terms.is_empty()) * 2;
        if len + add_len <= 500 && !terms.iter().any(|t| t.eq_ignore_ascii_case(&clipped)) {
            len += add_len;
            terms.push(clipped);
        }
    };
    for word in vocabulary.split([',', ';', '\n']).take(100) {
        push(word);
    }
    for name in names.take(12) {
        push(name);
    }
    (!terms.is_empty()).then(|| terms.join(", "))
}

pub fn timestamp(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

pub fn format_transcript(segments: &[Segment]) -> String {
    format_reading(segments, &Default::default())
}

pub fn format_reading(segments: &[Segment], notes: &crate::speakers::SpeakerNotes) -> String {
    render_turns(&reading_turns(segments, notes))
}

/// La voz que se muestra al leer, incluida cualquier corrección local. Cada
/// turno conserva el comienzo del segmento firmado, aun si se dividió su texto.
pub struct TranscriptTurn {
    pub seq: u32,
    pub at: usize,
    pub start_ms: u64,
    pub label: Option<String>,
    pub text: String,
}

pub fn reading_turns(segments: &[Segment], notes: &crate::speakers::SpeakerNotes) -> Vec<TranscriptTurn> {
    let mut turns = Vec::new();
    let aliases = crate::speakers::voice_aliases(segments.iter().filter_map(|s| s.speaker.as_deref()));
    for segment in segments {
        if notes.hidden.contains(&segment.seq) {
            continue;
        }
        for turn in notes.reading(segment, &aliases) {
            let label = (turn.voice.is_some() || notes.turns.contains_key(&segment.seq) || notes.call_names.contains_key(&segment.seq))
                .then(|| turn.label.to_owned());
            turns.push(TranscriptTurn { seq: segment.seq, at: turn.at, start_ms: segment.start_ms, label, text: turn.text.into() });
        }
    }
    turns
}

pub fn render_turns(turns: &[TranscriptTurn]) -> String {
    let mut out = String::new();
    for turn in turns {
        out.push_str(&format!("[{}] ", timestamp(turn.start_ms)));
        if let Some(label) = &turn.label {
            out.push_str(label);
            out.push_str(": ");
        }
        out.push_str(&turn.text);
        out.push('\n');
    }
    out
}

/// (rol, contenido) listos para el worker.
pub fn summary_messages(template_id: &str, transcript: &str) -> Vec<(String, String)> {
    let t = template(template_id);
    if t.id == "general" {
        return vec![
            ("system".into(), "Write the entire note in Spanish, including headings. Cite supporting timestamps from the transcript in square brackets.".into()),
            ("user".into(), yogurt::MeetingContext::default().notes(transcript, false)),
        ];
    }
    vec![
        ("system".into(), system(CITE_TIME)),
        (
            "user".into(),
            format!("<transcripcion>\n{transcript}\n</transcripcion>\n\n{}", t.instructions),
        ),
    ]
}

pub fn question_messages(transcript: &str, history: &[ChatTurn], question: &str) -> Vec<(String, String)> {
    let mut msgs = vec![
        ("system".into(), system(CITE_TIME)),
        (
            "user".into(),
            format!(
                "Esta es la transcripción sobre la que te voy a preguntar:\n<<<\n{transcript}>>>\n\nRespondé de forma breve y concreta."
            ),
        ),
        ("assistant".into(), "Entendido. ¿Qué querés saber?".into()),
    ];
    for t in history.iter().rev().take(3).rev() {
        msgs.push(("user".into(), t.question.clone()));
        msgs.push(("assistant".into(), t.answer.clone()));
    }
    msgs.push(("user".into(), question.to_string()));
    msgs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(timestamp(65_000), "01:05");
        assert_eq!(timestamp(3_725_000), "1:02:05");
    }

    #[test]
    fn unknown_template_falls_back_to_general() {
        assert_eq!(template("clinico").id, "general");
    }
}
