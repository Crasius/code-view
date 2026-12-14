//! The title a new pull request starts with: its source branch's name read as a sentence, so a
//! pull request from `feature/add-login-page` opens as "Add login page" without typing. A ticket
//! id at the start of the name (`ABC-123-null-check`) stays in front, upper case ("ABC-123 Null
//! check"). The user's own title replaces it; the form stops deriving once they typed.

/// `branch`'s last path segment as a sentence: separators become spaces, the first letter upper
/// case, a leading ticket id kept in front.
pub(crate) fn from_branch(branch: &str) -> String {
    let last = branch.trim().rsplit('/').next().unwrap_or_default();
    let (ticket, rest) = split_ticket(last);
    let words: Vec<&str> = rest.split(['-', '_', ' ']).filter(|word| !word.is_empty()).collect();
    let sentence = capitalized(&words.join(" "));
    match ticket {
        Some(ticket) if sentence.is_empty() => ticket.to_uppercase(),
        Some(ticket) => format!("{} {sentence}", ticket.to_uppercase()),
        None => sentence,
    }
}

/// A leading ticket id (letters, a dash, digits) and the rest after it and its separator.
fn split_ticket(segment: &str) -> (Option<&str>, &str) {
    let letters = segment.bytes().take_while(u8::is_ascii_alphabetic).count();
    let after_letters = &segment[letters..];
    if !(2..=10).contains(&letters) || !after_letters.starts_with('-') {
        return (None, segment);
    }
    let digits = after_letters[1..].bytes().take_while(u8::is_ascii_digit).count();
    let end = letters + 1 + digits;
    let rest = &segment[end..];
    if digits == 0 || !(rest.is_empty() || rest.starts_with(['-', '_'])) {
        return (None, segment);
    }
    (Some(&segment[..end]), rest.trim_start_matches(['-', '_']))
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::from_branch;

    #[test]
    fn a_branch_name_reads_as_a_sentence() {
        assert_eq!(from_branch("feature/add-login-page"), "Add login page");
        assert_eq!(from_branch("fix_null_check"), "Fix null check");
        assert_eq!(from_branch("users/ada/rework"), "Rework", "only the last segment");
        assert_eq!(from_branch("main"), "Main");
        assert_eq!(from_branch(""), "");
    }

    #[test]
    fn a_leading_ticket_id_stays_in_front_in_upper_case() {
        assert_eq!(from_branch("bugfix/abc-123-null-check"), "ABC-123 Null check");
        assert_eq!(from_branch("PROJ-42"), "PROJ-42");
        assert_eq!(from_branch("v-2-cleanup"), "V 2 cleanup", "one letter is no ticket key");
        assert_eq!(from_branch("abc-12x"), "Abc 12x", "digits must end the id");
    }
}
