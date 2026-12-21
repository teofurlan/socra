//! Port of `server/src/socra_server/domain/handoff.py`.

/// Port of `retry_prompt` (`server/src/socra_server/domain/handoff.py:50`).
pub fn retry_prompt(missing: Vec<String>) -> Result<String, String> {
    Ok(format!(
        "The summary is incomplete or not valid JSON. Missing or invalid: {}. \
         Reply again with only the complete JSON object.",
        missing.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::retry_prompt;

    #[test]
    fn names_the_missing_fields_in_order() {
        let text = retry_prompt(vec!["goal".into(), "decisions".into()]).unwrap();
        assert_eq!(
            text,
            "The summary is incomplete or not valid JSON. Missing or invalid: goal, decisions. \
             Reply again with only the complete JSON object."
        );
    }

    #[test]
    fn an_empty_list_leaves_the_slot_blank() {
        assert!(retry_prompt(vec![]).unwrap().contains("invalid: . Reply"));
    }
}
