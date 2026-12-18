//! The few settings of the app, in one small text file (`name=value` lines) in the config folder.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// A desktop notification for new mail in the Inbox and its subfolders, and for event reminders.
    pub notifications: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            notifications: true,
        }
    }
}

/// Where the settings live: `settings` in the app's config folder.
pub fn default_path() -> Option<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", crate::APP_ID)?;
    Some(dirs.config_dir().join("settings"))
}

impl Settings {
    /// What the file says; a missing or unreadable file, or a line that makes no sense, leaves
    /// the default.
    pub fn load_from(path: &Path) -> Settings {
        let mut settings = Settings::default();
        let Ok(text) = std::fs::read_to_string(path) else {
            return settings;
        };
        for line in text.lines() {
            if let Some((name, value)) = line.split_once('=') {
                match (name.trim(), value.trim()) {
                    ("notifications", "on") => settings.notifications = true,
                    ("notifications", "off") => settings.notifications = false,
                    _ => {}
                }
            }
        }
        settings
    }

    pub fn load() -> Settings {
        default_path().map_or_else(Settings::default, |path| Settings::load_from(&path))
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let state = if self.notifications { "on" } else { "off" };
        std::fs::write(path, format!("notifications={state}\n"))
    }

    pub fn save(&self) {
        if let Some(path) = default_path() {
            let _ = self.save_to(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Settings;

    #[test]
    fn settings_round_trip_and_a_bad_file_leaves_the_defaults() {
        let folder =
            std::env::temp_dir().join(format!("rusty-outlook-settings-{}", std::process::id()));
        let path = folder.join("nested").join("settings");
        assert!(Settings::load_from(&path).notifications);
        Settings {
            notifications: false,
        }
        .save_to(&path)
        .unwrap();
        assert!(!Settings::load_from(&path).notifications);
        Settings {
            notifications: true,
        }
        .save_to(&path)
        .unwrap();
        assert!(Settings::load_from(&path).notifications);
        std::fs::write(&path, "nonsense\nnotifications=maybe\n").unwrap();
        assert!(Settings::load_from(&path).notifications);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
