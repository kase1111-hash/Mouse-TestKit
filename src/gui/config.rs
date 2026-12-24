//! Configuration persistence for Mouse TRAP
//!
//! Saves and loads user preferences to a config file

use crate::panels::{DpiSetting, DEFAULT_DISTANCE_INCHES};
use mouse_testkit::analysis::diagnostics::Config as DiagConfig;
use mouse_testkit::analysis::stutter::DEFAULT_STUTTER_MULTIPLIER;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::ops::RangeInclusive;
use std::path::PathBuf;

// Ranges the settings widgets allow. Loaded values are clamped to these so a
// hand-edited or stale config file cannot set a value the UI would never
// offer, such as a 300 ms double-click threshold that would flag every
// normal double click as switch bounce.

/// Stutter panel sensitivity slider.
pub const STUTTER_MULTIPLIER_RANGE: RangeInclusive<f64> = 1.5..=4.0;
/// DPI panel target DPI field. Current sensors reach about 45,000 DPI; the
/// upper bound leaves headroom.
pub const DPI_TARGET_RANGE: RangeInclusive<u32> = 50..=64_000;
/// DPI panel movement distance field (inches): up to about the width of a
/// large pad.
pub const DPI_DISTANCE_RANGE: RangeInclusive<f32> = 0.5..=24.0;
/// Double-click panel threshold field (ms).
pub const DOUBLE_CLICK_THRESHOLD_RANGE: RangeInclusive<f64> = 10.0..=100.0;

/// Version of the settings' defaults, saved with them. Files written before
/// it existed read as 0.
pub const CONFIG_VERSION: u32 = 2;

/// The stutter sensitivity every file before [`CONFIG_VERSION`] 1 was saved
/// with unless it was moved. At 2.0x a single missed poll at 125-500 Hz
/// (exactly twice the interval) sat on the threshold, so timing noise
/// decided whether it was a stutter; the CLI and Auto Diagnostics use 2.5x.
const OLD_DEFAULT_STUTTER_MULTIPLIER: f64 = 2.0;

/// The DPI distance every file before [`CONFIG_VERSION`] 2 was saved with
/// unless it was changed: so short that placing the mouse by hand decides
/// whether a DPI reads accurate.
const OLD_DEFAULT_DPI_DISTANCE: f32 = 2.0;

/// What the settings file calls a mouse, from its `InputDevice::unit`. That
/// can hold a serial number or a Bluetooth address, so only a hash of it is
/// written. FNV-1a, as the standard library's hasher may change between
/// Rust versions.
pub fn mouse_key(unit: &str) -> String {
    let hash = unit.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// User configuration that persists between sessions
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// [`CONFIG_VERSION`] when saved; 0 for files from before it.
    #[serde(default)]
    pub version: u32,

    /// Stutter detection sensitivity (lower = more sensitive)
    pub stutter_threshold_multiplier: f64,

    /// DPI test target value
    pub dpi_target: u32,

    /// The user said that `dpi_target` is the mouse's DPI. False in files
    /// from before it was asked; a value other than the default 800 was
    /// entered by the user, so it counts as confirmed either way.
    #[serde(default)]
    pub dpi_confirmed: bool,

    /// It was taken from a measurement ([`DpiSetting::measured`]).
    #[serde(default)]
    pub dpi_measured: bool,

    /// Whose DPI that is ([`mouse_key`]). None in files from before it was
    /// saved, and for a DPI given before any mouse was seen: it belongs to
    /// the first mouse measured.
    #[serde(default)]
    pub dpi_mouse: Option<String>,

    /// The DPIs the user confirmed for other mice.
    #[serde(default)]
    pub other_mice_dpi: BTreeMap<String, DpiSetting>,

    /// DPI test movement distance in inches
    pub dpi_distance_inches: f32,

    /// Double-click detection threshold in milliseconds
    pub double_click_threshold_ms: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            // Same multiplier as the CLI Stutter test and Auto Diagnostics
            stutter_threshold_multiplier: DEFAULT_STUTTER_MULTIPLIER,
            dpi_target: 800,
            dpi_confirmed: false,
            dpi_measured: false,
            dpi_mouse: None,
            other_mice_dpi: BTreeMap::new(),
            dpi_distance_inches: DEFAULT_DISTANCE_INCHES,
            // Same press-to-press bounce threshold as Auto Diagnostics
            double_click_threshold_ms: DiagConfig::default().bounce_threshold_ms,
        }
    }
}

impl Config {
    /// Parse a config file, clamping every value to the range its widget
    /// allows.
    pub fn parse(contents: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str::<Self>(contents).map(Self::sanitized)
    }

    /// Clamp every value to the range its widget allows. A value that is not
    /// a finite number falls back to the default. A file from before
    /// [`CONFIG_VERSION`] 1 that still holds the old stutter default gets
    /// the new one, and one from before 2 the new DPI distance; settings the
    /// user changed are kept.
    pub fn sanitized(self) -> Self {
        let defaults = Self::default();
        let stutter_threshold_multiplier = if self.version < 1
            && self.stutter_threshold_multiplier == OLD_DEFAULT_STUTTER_MULTIPLIER
        {
            defaults.stutter_threshold_multiplier
        } else {
            self.stutter_threshold_multiplier
        };
        let dpi_distance_inches =
            if self.version < 2 && self.dpi_distance_inches == OLD_DEFAULT_DPI_DISTANCE {
                defaults.dpi_distance_inches
            } else {
                self.dpi_distance_inches
            };
        let clamp = |v: f64, r: &RangeInclusive<f64>, d: f64| {
            if v.is_finite() {
                v.clamp(*r.start(), *r.end())
            } else {
                d
            }
        };
        let clamp_dpi = |dpi: u32| dpi.clamp(*DPI_TARGET_RANGE.start(), *DPI_TARGET_RANGE.end());
        let mut other_mice_dpi = self.other_mice_dpi;
        other_mice_dpi
            .values_mut()
            .for_each(|dpi| dpi.value = clamp_dpi(dpi.value));
        Self {
            version: CONFIG_VERSION,
            stutter_threshold_multiplier: clamp(
                stutter_threshold_multiplier,
                &STUTTER_MULTIPLIER_RANGE,
                defaults.stutter_threshold_multiplier,
            ),
            dpi_target: clamp_dpi(self.dpi_target),
            dpi_confirmed: self.dpi_confirmed || self.dpi_target != defaults.dpi_target,
            dpi_measured: self.dpi_measured,
            dpi_mouse: self.dpi_mouse,
            other_mice_dpi,
            dpi_distance_inches: if dpi_distance_inches.is_finite() {
                dpi_distance_inches.clamp(*DPI_DISTANCE_RANGE.start(), *DPI_DISTANCE_RANGE.end())
            } else {
                defaults.dpi_distance_inches
            },
            double_click_threshold_ms: clamp(
                self.double_click_threshold_ms,
                &DOUBLE_CLICK_THRESHOLD_RANGE,
                defaults.double_click_threshold_ms,
            ),
        }
    }

    /// The DPI of [`Self::dpi_mouse`].
    pub fn dpi(&self) -> DpiSetting {
        DpiSetting {
            value: self.dpi_target,
            confirmed: self.dpi_confirmed,
            measured: self.dpi_measured,
        }
    }

    pub fn set_dpi(&mut self, dpi: DpiSetting) {
        self.dpi_target = dpi.value;
        self.dpi_confirmed = dpi.confirmed;
        self.dpi_measured = dpi.measured;
    }

    /// Keep the DPI of a mouse that is not measured any more. One that was
    /// only assumed is not kept.
    pub fn remember_dpi(&mut self, mouse: String, dpi: DpiSetting) {
        if dpi.confirmed {
            self.other_mice_dpi.insert(mouse, dpi);
        } else {
            self.other_mice_dpi.remove(&mouse);
        }
    }

    /// Load config from disk, or return default if not found
    pub fn load() -> Self {
        let path = Self::config_path();

        match fs::read_to_string(&path) {
            Ok(contents) => match Self::parse(&contents) {
                Ok(config) => config,
                Err(e) => {
                    eprintln!("Warning: Failed to parse config file: {}", e);
                    eprintln!("Using default settings.");
                    Self::default()
                }
            },
            Err(_) => {
                // Config file doesn't exist yet, use defaults
                Self::default()
            }
        }
    }

    /// Save config to disk
    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();

        // Ensure directory exists
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create config directory: {}", e))?;
        }

        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config: {}", e))?;

        fs::write(&path, json).map_err(|e| format!("Failed to write config file: {}", e))?;

        Ok(())
    }

    /// Get the config file path based on platform
    fn config_path() -> PathBuf {
        let config_dir = Self::config_dir();
        config_dir.join("config.json")
    }

    /// Get the config directory based on platform
    fn config_dir() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            // Use %APPDATA%/mouse-trap on Windows
            if let Ok(appdata) = std::env::var("APPDATA") {
                return PathBuf::from(appdata).join("mouse-trap");
            }
        }

        #[cfg(target_os = "macos")]
        {
            // Use ~/Library/Application Support/mouse-trap on macOS
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("mouse-trap");
            }
        }

        #[cfg(target_os = "linux")]
        {
            // Use XDG config dir or ~/.config on Linux
            if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
                return PathBuf::from(xdg).join("mouse-trap");
            }
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home).join(".config").join("mouse-trap");
            }
        }

        // Fallback: current directory
        PathBuf::from(".").join("mouse-trap-config")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_default() {
        let config = Config::default();
        assert_eq!(config.stutter_threshold_multiplier, 2.5);
        assert_eq!(
            config.stutter_threshold_multiplier,
            DiagConfig::default().stutter_multiplier
        );
        assert_eq!(config.dpi_target, 800);
        assert_eq!(config.dpi_distance_inches, 4.0);
        assert_eq!(config.double_click_threshold_ms, 50.0);
    }

    #[test]
    fn test_config_serialization() {
        let config = Config {
            version: CONFIG_VERSION,
            stutter_threshold_multiplier: 3.0,
            dpi_target: 1600,
            dpi_confirmed: true,
            dpi_measured: true,
            dpi_mouse: Some(mouse_key("mouse 1")),
            other_mice_dpi: BTreeMap::from([(mouse_key("mouse 2"), DpiSetting::given(3200))]),
            dpi_distance_inches: 4.0,
            double_click_threshold_ms: 75.0,
        };

        let json = serde_json::to_string(&config).unwrap();
        let loaded: Config = serde_json::from_str(&json).unwrap();

        assert_eq!(loaded.stutter_threshold_multiplier, 3.0);
        assert_eq!(loaded.dpi_target, 1600);
        assert_eq!(loaded.dpi(), config.dpi());
        assert_eq!(loaded.dpi_mouse, config.dpi_mouse);
        assert_eq!(loaded.other_mice_dpi, config.other_mice_dpi);
        assert_eq!(loaded.dpi_distance_inches, 4.0);
        assert_eq!(loaded.double_click_threshold_ms, 75.0);
    }

    #[test]
    fn test_a_mouse_is_saved_as_a_hash_that_stays_the_same() {
        // Published FNV-1a values: another result here would forget the DPI
        // of every mouse
        assert_eq!(mouse_key(""), "cbf29ce484222325");
        assert_eq!(mouse_key("a"), "af63dc4c8601ec8c");
        assert_eq!(mouse_key("foobar"), "85944171f73967e8");
        assert_ne!(mouse_key("G305 | usb-1 | A"), mouse_key("G305 | usb-1 | B"));
    }

    #[test]
    fn test_loaded_values_are_clamped_to_widget_ranges() {
        // A 300 ms threshold would call every normal double click bounce
        let loaded = Config::parse(
            r#"{"stutter_threshold_multiplier": 0.5, "dpi_target": 0,
                "dpi_distance_inches": 40.0, "double_click_threshold_ms": 300.0}"#,
        )
        .unwrap();
        assert_eq!(loaded.stutter_threshold_multiplier, 1.5);
        assert_eq!(loaded.dpi_target, *DPI_TARGET_RANGE.start());
        assert_eq!(loaded.dpi_distance_inches, *DPI_DISTANCE_RANGE.end());
        assert_eq!(loaded.double_click_threshold_ms, 100.0);

        let loaded = Config::parse(
            r#"{"stutter_threshold_multiplier": 9.0, "dpi_target": 99999,
                "dpi_distance_inches": 0.0, "double_click_threshold_ms": -5.0}"#,
        )
        .unwrap();
        assert_eq!(loaded.stutter_threshold_multiplier, 4.0);
        assert_eq!(loaded.dpi_target, *DPI_TARGET_RANGE.end());
        assert_eq!(loaded.dpi_distance_inches, *DPI_DISTANCE_RANGE.start());
        assert_eq!(loaded.double_click_threshold_ms, 10.0);

        let mut saved = Config::default();
        saved.remember_dpi(mouse_key("mouse"), DpiSetting::given(1_000_000));
        assert_eq!(
            saved.sanitized().other_mice_dpi[&mouse_key("mouse")].value,
            *DPI_TARGET_RANGE.end()
        );
    }

    #[test]
    fn test_widget_extremes_survive_save_and_load() {
        // A 26000 DPI mouse marked over 14 in, and the widgets' own limits
        for (dpi, inches) in [(26_000, 14.0), (64_000, 24.0), (50, 0.5)] {
            let saved = Config {
                dpi_target: dpi,
                dpi_distance_inches: inches,
                ..Config::default()
            };
            let loaded = Config::parse(&serde_json::to_string(&saved).unwrap()).unwrap();
            assert_eq!(loaded.dpi_target, dpi);
            assert_eq!(loaded.dpi_distance_inches, inches);
        }
    }

    #[test]
    fn test_dpi_counts_as_known_once_confirmed() {
        // A file from before the flag: 800 may just be the default, any
        // other value was entered
        let old = r#"{"stutter_threshold_multiplier": 2.5, "dpi_target": 800,
            "dpi_distance_inches": 4.0, "double_click_threshold_ms": 50.0}"#;
        assert!(!Config::parse(old).unwrap().dpi_confirmed);
        let entered = old.replace("800", "1600");
        let entered = Config::parse(&entered).unwrap();
        assert_eq!(entered.dpi(), DpiSetting::given(1600));
        // Whose it is was not saved then
        assert_eq!(entered.dpi_mouse, None);
        assert!(entered.other_mice_dpi.is_empty());
        // A confirmed 800 is kept
        let saved = Config {
            dpi_confirmed: true,
            ..Config::default()
        };
        let loaded = Config::parse(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!((loaded.dpi_target, loaded.dpi_confirmed), (800, true));
    }

    #[test]
    fn test_in_range_values_load_unchanged() {
        let json = serde_json::to_string(&Config::default()).unwrap();
        let loaded = Config::parse(&json).unwrap();
        let d = Config::default();
        assert_eq!(
            loaded.stutter_threshold_multiplier,
            d.stutter_threshold_multiplier
        );
        assert_eq!(loaded.dpi_target, d.dpi_target);
        assert_eq!(loaded.dpi_distance_inches, d.dpi_distance_inches);
        assert_eq!(
            loaded.double_click_threshold_ms,
            d.double_click_threshold_ms
        );
    }

    #[test]
    fn test_non_finite_values_fall_back_to_defaults() {
        let c = Config {
            stutter_threshold_multiplier: f64::NAN,
            dpi_distance_inches: f32::INFINITY,
            double_click_threshold_ms: f64::NAN,
            ..Config::default()
        }
        .sanitized();
        assert_eq!(c.stutter_threshold_multiplier, 2.5);
        assert_eq!(c.dpi_distance_inches, 4.0);
        assert_eq!(c.double_click_threshold_ms, 50.0);
    }

    #[test]
    fn test_old_default_dpi_distance_is_moved_to_the_new_one() {
        let old = r#"{"version": 1, "stutter_threshold_multiplier": 2.0, "dpi_target": 1600,
            "dpi_distance_inches": 2.0, "double_click_threshold_ms": 50.0}"#;
        let loaded = Config::parse(old).unwrap();
        assert_eq!(loaded.dpi_distance_inches, 4.0);
        // (this version's stutter sensitivity was a choice)
        assert_eq!(loaded.stutter_threshold_multiplier, 2.0);
        // Another distance, or 2 in chosen in this version, is kept
        let changed = old.replace("inches\": 2.0", "inches\": 3.0");
        assert_eq!(Config::parse(&changed).unwrap().dpi_distance_inches, 3.0);
        let chosen = old.replace("\"version\": 1", "\"version\": 2");
        assert_eq!(Config::parse(&chosen).unwrap().dpi_distance_inches, 2.0);
    }

    #[test]
    fn test_old_default_stutter_sensitivity_is_moved_to_the_new_one() {
        // A file from before the version field, never touched: 2.0 was the
        // default then
        let old = r#"{"stutter_threshold_multiplier": 2.0, "dpi_target": 1600,
            "dpi_distance_inches": 4.0, "double_click_threshold_ms": 50.0}"#;
        let loaded = Config::parse(old).unwrap();
        assert_eq!(loaded.stutter_threshold_multiplier, 2.5);
        assert_eq!(loaded.version, CONFIG_VERSION);
        assert_eq!(loaded.dpi_target, 1600);
        // A sensitivity the user moved is kept
        let moved = old.replace("2.0,", "3.2,");
        assert_eq!(
            Config::parse(&moved).unwrap().stutter_threshold_multiplier,
            3.2
        );
        // 2.0 chosen and saved by this version is kept too
        let chosen = Config {
            stutter_threshold_multiplier: 2.0,
            ..Config::default()
        };
        let json = serde_json::to_string(&chosen).unwrap();
        assert_eq!(
            Config::parse(&json).unwrap().stutter_threshold_multiplier,
            2.0
        );
    }
}
