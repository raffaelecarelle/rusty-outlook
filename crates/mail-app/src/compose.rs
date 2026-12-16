//! Rules of the composer: subjects, quoting, recipients and attached files.

use std::path::Path;

use graph::NewAttachment;

/// Most bytes of files attached to one message.
// ponytail: 10 MB in all, sent inline in the request; bigger files need an upload session.
pub const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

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

/// Reads a file to attach. Refuses what is not a regular file or alone exceeds the limit,
/// before reading it.
pub fn read_attachment(path: &Path) -> Result<NewAttachment, String> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| "That is not a file".to_owned())?;
    let metadata = std::fs::metadata(path).map_err(|error| format!("{name}: {error}"))?;
    if !metadata.is_file() {
        return Err(format!("{name} is not a file"));
    }
    if metadata.len() > MAX_ATTACHMENT_BYTES as u64 {
        return Err(format!("{name} is larger than 10 MB"));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{name}: {error}"))?;
    // ponytail: every file goes as octet-stream; the receiver's client picks by the extension.
    Ok(NewAttachment {
        name,
        content_type: "application/octet-stream".into(),
        bytes,
    })
}

/// Adds the files that fit under the total limit; the error names the first that did not.
pub fn add_attachments(
    files: &mut Vec<NewAttachment>,
    new: Vec<Result<NewAttachment, String>>,
) -> Option<String> {
    let mut problem = None;
    for file in new {
        match file {
            Ok(file) => {
                let used: usize = files.iter().map(|f| f.bytes.len()).sum();
                if used + file.bytes.len() > MAX_ATTACHMENT_BYTES {
                    problem.get_or_insert(format!("{} does not fit under 10 MB in all", file.name));
                } else {
                    files.push(file);
                }
            }
            Err(error) => {
                problem.get_or_insert(error);
            }
        }
    }
    problem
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

    #[test]
    fn files_are_read_and_the_limits_hold() {
        let dir = std::env::temp_dir().join(format!("rusty-outlook-attach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let small = dir.join("a.txt");
        std::fs::write(&small, b"hi").unwrap();
        let file = read_attachment(&small).unwrap();
        assert_eq!(
            (file.name.as_str(), file.bytes.as_slice()),
            ("a.txt", &b"hi"[..])
        );
        assert!(read_attachment(&dir).unwrap_err().contains("not a file"));
        assert!(read_attachment(&dir.join("missing")).is_err());
        let big = dir.join("big.bin");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_ATTACHMENT_BYTES as u64 + 1)
            .unwrap();
        assert!(
            read_attachment(&big)
                .unwrap_err()
                .contains("larger than 10 MB")
        );
        std::fs::remove_dir_all(&dir).unwrap();

        let part = |name: &str, len: usize| {
            Ok(NewAttachment {
                name: name.into(),
                content_type: String::new(),
                bytes: vec![0; len],
            })
        };
        let mut files = Vec::new();
        let problem = add_attachments(
            &mut files,
            vec![
                part("a", 6 << 20),
                part("b", 5 << 20),
                part("c", 1),
                Err("x failed".into()),
            ],
        );
        // "b" does not fit after "a"; "c" does; the first problem is the one told.
        assert_eq!(
            files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["a", "c"]
        );
        assert_eq!(
            problem.as_deref(),
            Some("b does not fit under 10 MB in all")
        );
    }
}
