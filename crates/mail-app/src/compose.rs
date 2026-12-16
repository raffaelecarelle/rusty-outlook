//! Text rules of the composer: subjects, quoting and recipients.

/// Most recipients accepted in one message.
const MAX_RECIPIENTS: usize = 50;

fn has_prefix(subject: &str, prefixes: &[&str]) -> bool {
    let lower = subject.trim_start().to_lowercase();
    prefixes.iter().any(|prefix| lower.starts_with(prefix))
}

pub fn reply_subject(subject: &str) -> String {
    if has_prefix(subject, &["re:"]) {
        subject.trim().to_owned()
    } else {
        format!("Re: {}", subject.trim())
    }
}

pub fn forward_subject(subject: &str) -> String {
    if has_prefix(subject, &["fw:", "fwd:"]) {
        subject.trim().to_owned()
    } else {
        format!("Fw: {}", subject.trim())
    }
}

/// The text of a reply: room to write, then the original quoted line by line.
pub fn reply_text(sender: &str, date: &str, original: &str) -> String {
    let quoted: Vec<String> = original
        .lines()
        .map(|line| format!("> {line}").trim_end().to_owned())
        .collect();
    format!("\n\nOn {date}, {sender} wrote:\n{}", quoted.join("\n"))
}

pub fn forward_text(sender: &str, date: &str, subject: &str, original: &str) -> String {
    format!(
        "\n\n---------- Forwarded message ----------\nFrom: {sender}\nDate: {date}\nSubject: {subject}\n\n{original}"
    )
}

/// Splits "a@x.org, b@y.org; c@z.org" and checks each address has the shape `name@host`.
// ponytail: a shape check only; the server refuses what it cannot deliver.
pub fn recipients(text: &str) -> Result<Vec<String>, String> {
    let list: Vec<String> = text
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    if list.is_empty() {
        return Err("Add at least one recipient".into());
    }
    if list.len() > MAX_RECIPIENTS {
        return Err(format!("At most {MAX_RECIPIENTS} recipients"));
    }
    for address in &list {
        let valid = address.split_once('@').is_some_and(|(name, host)| {
            !name.is_empty() && host.contains('.') && !host.contains('@')
        });
        if !valid {
            return Err(format!("\"{address}\" is not an email address"));
        }
    }
    Ok(list)
}

/// Like [`recipients`], but an empty list is fine (the Cc and Bcc fields).
pub fn optional_recipients(text: &str) -> Result<Vec<String>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    recipients(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_get_one_prefix() {
        assert_eq!(reply_subject("Plan"), "Re: Plan");
        assert_eq!(reply_subject("RE: Plan"), "RE: Plan");
        assert_eq!(forward_subject("Plan"), "Fw: Plan");
        assert_eq!(forward_subject("Fwd: Plan"), "Fwd: Plan");
    }

    #[test]
    fn a_reply_quotes_every_line() {
        assert_eq!(
            reply_text("Ann", "16/12/2026 10:00", "hi\n\nbye"),
            "\n\nOn 16/12/2026 10:00, Ann wrote:\n> hi\n>\n> bye"
        );
    }

    #[test]
    fn recipients_are_split_and_checked() {
        assert_eq!(
            recipients("a@x.org, b@y.org; c@z.org").unwrap(),
            ["a@x.org", "b@y.org", "c@z.org"]
        );
        assert!(recipients("  ").is_err());
        assert!(recipients("nobody").is_err());
        assert!(recipients("a@b").is_err());
        assert!(recipients("@x.org").is_err());
        assert!(recipients("a@b@c.org").is_err());
        assert!(optional_recipients(" ").unwrap().is_empty());
        assert!(optional_recipients("nobody").is_err());
    }
}
