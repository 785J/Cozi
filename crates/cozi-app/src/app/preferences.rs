use std::path::PathBuf;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

const SETTINGS_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

impl Default for ThemePreference {
    fn default() -> Self {
        Self::System
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageQuality {
    Standard,
    High,
}

impl Default for ImageQuality {
    fn default() -> Self {
        Self::Standard
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPreferences {
    pub version: u32,
    pub theme: ThemePreference,
    pub landscape_cards: bool,
    pub image_quality: ImageQuality,
    pub worker_threads: u8,
    pub bitmap_ram_cap_mib: u16,
    pub search_shortcut_enabled: bool,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            theme: ThemePreference::System,
            landscape_cards: false,
            image_quality: ImageQuality::Standard,
            worker_threads: 4,
            bitmap_ram_cap_mib: 16,
            search_shortcut_enabled: true,
        }
    }
}

impl AppPreferences {
    pub fn validate(&mut self) {
        self.version = SETTINGS_VERSION;
        self.worker_threads = self.worker_threads.clamp(1, 8);
        self.bitmap_ram_cap_mib = self.bitmap_ram_cap_mib.clamp(8, 512);
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        let mut preferences: Self = serde_json::from_str(json)
            .map_err(|error| format!("invalid settings JSON: {error}"))?;
        preferences.validate();
        Ok(preferences)
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map_err(|error| format!("could not encode settings: {error}"))
    }
}

#[derive(Debug, Clone)]
pub struct PreferencesStore {
    path: PathBuf,
}

impl PreferencesStore {
    pub fn resolve() -> Result<Self, String> {
        let project = ProjectDirs::from("app", "Cozi", "Cozi")
            .ok_or_else(|| "could not determine the Cozi config directory".to_string())?;
        Ok(Self {
            path: project.config_dir().join("settings.json"),
        })
    }

    pub fn load(&self) -> Result<AppPreferences, String> {
        let json = match std::fs::read_to_string(&self.path) {
            Ok(json) => json,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AppPreferences::default());
            }
            Err(error) => {
                return Err(format!("could not read settings file: {error}"));
            }
        };
        AppPreferences::from_json(&json)
    }

    pub fn save(&self, preferences: &AppPreferences) -> Result<(), String> {
        let mut preferences = preferences.clone();
        preferences.validate();
        let json = preferences.to_json()?;
        let parent = self
            .path
            .parent()
            .ok_or_else(|| "settings path has no parent directory".to_string())?;
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("could not create settings directory: {error}"))?;

        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, json)
            .map_err(|error| format!("could not write temporary settings file: {error}"))?;
        std::fs::rename(&temporary, &self.path)
            .map_err(|error| format!("could not replace settings file: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_use_defaults_and_values_are_validated() {
        let preferences =
            AppPreferences::from_json(r#"{"worker_threads":99,"bitmap_ram_cap_mib":2}"#).unwrap();
        assert_eq!(preferences.worker_threads, 8);
        assert_eq!(preferences.bitmap_ram_cap_mib, 8);
        assert_eq!(preferences.theme, ThemePreference::System);
        assert!(!preferences.landscape_cards);
        assert!(preferences.search_shortcut_enabled);
    }

    #[test]
    fn preferences_round_trip_as_json() {
        let mut expected = AppPreferences::default();
        expected.theme = ThemePreference::Dark;
        expected.landscape_cards = true;
        expected.search_shortcut_enabled = false;

        let actual = AppPreferences::from_json(&expected.to_json().unwrap()).unwrap();

        assert_eq!(actual.theme, expected.theme);
        assert_eq!(actual.landscape_cards, expected.landscape_cards);
        assert_eq!(
            actual.search_shortcut_enabled,
            expected.search_shortcut_enabled
        );
    }

    #[test]
    fn settings_json_does_not_contain_credentials() {
        let json = AppPreferences::default().to_json().unwrap();
        assert!(!json.contains("API_KEY"));
        assert!(!json.contains("secret"));
    }
}
