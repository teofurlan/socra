//! Port of `server/src/socra_server/domain/speech.py`: the one language Socra listens and
//! speaks in, chosen by `SOCRA_LANGUAGE` when the process starts (default `en`).

#![expect(
    dead_code,
    reason = "later units read the voice and hallucination fields"
)]

use std::sync::LazyLock;

use super::pyrepr::py_repr;
use super::vocabulary::py_strip;

pub const LANGUAGE_ENV: &str = "SOCRA_LANGUAGE";
pub const DEFAULT_LANGUAGE: &str = "en";

/// The language whose phonemes read glossary terms inside a text spoken in another language.
pub const TERM_PHONEME_LANGUAGE: &str = "en-us";

/// Port of the frozen dataclass `Language`.
#[derive(Debug)]
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
    pub voice_id: &'static str,
    pub voice_label: &'static str,
    pub voice_model: &'static str,
    pub voice_speaker: Option<i64>,
    pub voice_length_scale: f64,
    pub silence_hallucinations: &'static [&'static str],
    pub command_phrases: &'static [(&'static str, &'static [&'static str])],
    pub polite_words: &'static [&'static str],
    pub abbreviations: &'static [&'static str],
    pub english_terms: bool,
}

/// Port of `LANGUAGES`, in the dict's insertion order.
pub static LANGUAGES: [Language; 2] = [
    Language {
        code: "en",
        name: "English",
        voice_id: "libritts_r",
        voice_label: "LibriTTS-R speaker 0 (US English)",
        voice_model: "en/en_US/libritts_r/medium/en_US-libritts_r-medium",
        voice_speaker: Some(0),
        voice_length_scale: 1.0,
        silence_hallucinations: &[
            "thanks for watching",
            "subtitles by",
            "amara.org",
            "please subscribe",
        ],
        command_phrases: &[],
        polite_words: &[],
        abbreviations: &[],
        english_terms: false,
    },
    Language {
        code: "es",
        name: "Spanish",
        voice_id: "daniela",
        voice_label: "Daniela (Argentina)",
        voice_model: "es/es_AR/daniela/high/es_AR-daniela-high",
        voice_speaker: None,
        voice_length_scale: 1.2,
        silence_hallucinations: &[
            "subtítulos realizados por",
            "amara.org",
            "gracias por ver",
            "suscríbete",
        ],
        command_phrases: &[
            ("pause", &["pausa", "espera", "un momento"]),
            (
                "repeat",
                &["repite", "repetir", "otra vez", "de nuevo", "repitelo"],
            ),
            (
                "back",
                &["atras", "anterior", "vuelve", "volver", "paso anterior"],
            ),
            (
                "next",
                &["siguiente", "adelante", "salta", "paso siguiente"],
            ),
            (
                "resume",
                &["continua", "continuar", "sigue", "seguir", "reanuda"],
            ),
            ("stop", &["para", "parar", "detente", "basta", "ya basta"]),
        ],
        polite_words: &["por", "favor"],
        abbreviations: &["sr", "sra", "srta", "dra", "pág", "pag", "núm", "ej"],
        english_terms: true,
    },
];

fn by_code(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|language| language.code == code)
}

fn default_language() -> &'static Language {
    // INFALLIBLE: DEFAULT_LANGUAGE is a row of LANGUAGES, as in the original.
    by_code(DEFAULT_LANGUAGE).expect("DEFAULT_LANGUAGE is a row of LANGUAGES")
}

/// Port of `resolve_language`: the row for `code`; an empty or unknown value gives the default
/// and logs a warning on stderr, as the original's logging setup does.
pub fn resolve_language(code: Option<&str>) -> &'static Language {
    let wanted = py_strip(code.unwrap_or("")).to_lowercase();
    if wanted.is_empty() {
        return default_language();
    }
    match by_code(&wanted) {
        Some(language) => language,
        None => {
            let known: Vec<&str> = LANGUAGES.iter().map(|language| language.code).collect();
            eprintln!(
                "socra_server.domain.speech WARNING Ignoring unknown {LANGUAGE_ENV}={}; using {DEFAULT_LANGUAGE} (known: {})",
                py_repr(code.unwrap_or("")),
                known.join(", "),
            );
            default_language()
        }
    }
}

/// Port of `LANGUAGE`: read once, when first used.
pub static LANGUAGE: LazyLock<&'static Language> =
    LazyLock::new(|| resolve_language(std::env::var(LANGUAGE_ENV).ok().as_deref()));

/// Port of `SPEECH_LANGUAGE`.
pub fn speech_language() -> &'static str {
    LANGUAGE.code
}

/// Port of `SPEECH_LANGUAGE_NAME`.
pub fn speech_language_name() -> &'static str {
    LANGUAGE.name
}

/// Port of `SPEECH_COMMAND_PHRASES`.
pub fn speech_command_phrases() -> &'static [(&'static str, &'static [&'static str])] {
    LANGUAGE.command_phrases
}

/// Port of `SPEECH_POLITE_WORDS`.
pub fn speech_polite_words() -> &'static [&'static str] {
    LANGUAGE.polite_words
}

/// Port of `SPEECH_ABBREVIATIONS`.
pub fn speech_abbreviations() -> &'static [&'static str] {
    LANGUAGE.abbreviations
}

/// Port of `SPEECH_ENGLISH_TERMS`.
pub fn speech_english_terms() -> bool {
    LANGUAGE.english_terms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_or_blank_code_gives_the_default() {
        assert_eq!(resolve_language(None).code, "en");
        assert_eq!(resolve_language(Some("  ")).code, "en");
    }

    #[test]
    fn code_is_trimmed_and_lowercased() {
        assert_eq!(resolve_language(Some(" ES ")).code, "es");
    }

    #[test]
    fn unknown_code_gives_the_default() {
        assert_eq!(resolve_language(Some("fr")).code, "en");
    }

    #[test]
    fn code_is_stripped_like_python() {
        assert_eq!(resolve_language(Some("\u{1c}es\u{1f}")).code, "es");
        assert_eq!(resolve_language(Some("\u{1d}")).code, "en");
    }
}
