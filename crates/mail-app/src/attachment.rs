//! Saving an attachment to the user's Downloads folder.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Largest attachment that is downloaded: the REST API sends it as base64 inside JSON, so a
/// big file would sit in memory several times over.
// ponytail: 10 MB; bigger files need the raw `$value` stream, which the session cannot carry yet.
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;

/// A name that stays inside the folder it is written to: no separators or characters that
/// Windows refuses, no leading dot (hidden files, `..`), a sane length.
pub fn file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    // Windows also drops trailing dots and spaces, so `a.` would land as `a`.
    let clean: String = clean
        .trim()
        .trim_start_matches('.')
        .chars()
        .take(150)
        .collect();
    let clean = clean.trim_end_matches(['.', ' ']);
    // Device names (`CON`, `NUL.txt`, `com1`, …) open a device on Windows, not a file.
    let stem = clean
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        });
    if clean.is_empty() {
        "attachment".into()
    } else if device {
        format!("_{clean}")
    } else {
        clean.to_owned()
    }
}

/// Writes `bytes` to a new file in `dir`, named `name` or `name (1)`, `name (2)`, … so that an
/// existing file is never overwritten. Returns the path written.
pub fn save_to(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = file_name(name);
    let path = Path::new(&name);
    let stem = path
        .file_stem()
        .map_or(name.clone(), |s| s.to_string_lossy().into_owned());
    let extension = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()));
    for attempt in 0..1000 {
        let candidate = if attempt == 0 {
            name.clone()
        } else {
            format!(
                "{stem} ({attempt}){}",
                extension.as_deref().unwrap_or_default()
            )
        };
        let target = dir.join(candidate);
        // `create_new` fails on an existing file or link, so nothing is overwritten or followed.
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(target);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many files with that name",
    ))
}

/// The Downloads folder of the user.
pub fn downloads() -> Option<PathBuf> {
    directories::UserDirs::new().and_then(|dirs| dirs.download_dir().map(Path::to_path_buf))
}

pub fn size_label(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_device_names_and_trailing_dots_are_made_safe() {
        assert_eq!(file_name("NUL"), "_NUL");
        assert_eq!(file_name("con.txt"), "_con.txt");
        assert_eq!(file_name("Com1.log"), "_Com1.log");
        assert_eq!(file_name("report."), "report");
        assert_eq!(file_name("report. . "), "report");
        // Near misses stay as they are.
        assert_eq!(file_name("console.txt"), "console.txt");
        assert_eq!(file_name("com10.txt"), "com10.txt");
    }

    #[test]
    fn names_cannot_leave_the_folder_or_hide() {
        assert_eq!(file_name("plan.pdf"), "plan.pdf");
        assert_eq!(file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(file_name("..\\x.exe"), "_x.exe");
        assert_eq!(file_name(".bashrc"), "bashrc");
        assert_eq!(file_name(".."), "attachment");
        assert_eq!(file_name("  "), "attachment");
        assert_eq!(file_name("a\nb:c"), "a_b_c");
        assert_eq!(file_name(&"x".repeat(500)).len(), 150);
    }

    #[test]
    fn a_second_file_with_the_same_name_gets_a_number() {
        let dir = std::env::temp_dir().join(format!("rusty-outlook-test-{}", std::process::id()));
        let first = save_to(&dir, "a.txt", b"one").unwrap();
        let second = save_to(&dir, "a.txt", b"two").unwrap();
        let third = save_to(&dir, "../a.txt", b"three").unwrap();
        let names: Vec<_> = [&first, &second, &third]
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.txt", "a (1).txt", "_a.txt"]);
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(size_label(12), "12 B");
        assert_eq!(size_label(2048), "2.0 KB");
        assert_eq!(size_label(5 * 1_048_576), "5.0 MB");
    }
}
