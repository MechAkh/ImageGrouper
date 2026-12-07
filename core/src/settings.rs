//! Settings (`Settings` of IPC.md): parsed field by field, a missing,
//! wrong-typed or out-of-range field keeps its default, unknown keys are
//! kept and written back, the file is written atomically (temp file +
//! rename). Every function takes the path, so tests never touch the real
//! data folder.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::model::{LonerRule, OutputMode, Theme};
use crate::vector::{DEFAULT_SIMILARITY, MAX_SIMILARITY, MIN_SIMILARITY};

/// The app's data folder name under `%LOCALAPPDATA%`.
pub const APP_DIR: &str = "ImageGrouper";
/// Allowed `thumbSize` range.
pub const THUMB_MIN: u32 = 120;
/// Allowed `thumbSize` range.
pub const THUMB_MAX: u32 = 360;
/// Default `thumbSize`.
pub const THUMB_DEFAULT: u32 = 180;

/// The known keys; everything else is kept in [`Settings::extra`].
const KNOWN: &[&str] = &[
    "recursive",
    "similarity",
    "useCache",
    "loners",
    "outputMode",
    "destination",
    "subfolders",
    "thumbSize",
    "theme",
];

/// `Settings`.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Scan sub-folders.
    pub recursive: bool,
    /// The slider, 30..=95.
    pub similarity: u32,
    /// Use the vector cache.
    pub use_cache: bool,
    /// What happens to images that match nothing.
    pub loners: LonerRule,
    /// The last output mode.
    pub output_mode: OutputMode,
    /// The last destination folder, "" when none.
    pub destination: String,
    /// A subfolder per group.
    pub subfolders: bool,
    /// Tile width in CSS px, 120..=360.
    pub thumb_size: u32,
    /// The theme.
    pub theme: Theme,
    /// Keys this version does not know, kept as they were.
    pub extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            recursive: true,
            similarity: DEFAULT_SIMILARITY,
            use_cache: true,
            loners: LonerRule::Own,
            output_mode: OutputMode::Copy,
            destination: String::new(),
            subfolders: false,
            thumb_size: THUMB_DEFAULT,
            theme: Theme::Dark,
            extra: Map::new(),
        }
    }
}

/// `%LOCALAPPDATA%\ImageGrouper`, or `None` when the variable is not set.
pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(APP_DIR))
}

fn int_in(v: Option<&Value>, lo: u32, hi: u32) -> Option<u32> {
    let n = v?.as_u64()?;
    let n = u32::try_from(n).ok()?;
    (lo..=hi).contains(&n).then_some(n)
}

fn enum_of<T: serde::de::DeserializeOwned>(v: Option<&Value>) -> Option<T> {
    let s = v?.as_str()?;
    serde_json::from_value(Value::String(s.to_string())).ok()
}

impl Settings {
    /// Parses a JSON value field by field.
    pub fn from_value(v: &Value) -> Settings {
        let d = Settings::default();
        let Some(o) = v.as_object() else {
            return d;
        };
        let b = |k: &str, def: bool| o.get(k).and_then(Value::as_bool).unwrap_or(def);
        Settings {
            recursive: b("recursive", d.recursive),
            similarity: int_in(o.get("similarity"), MIN_SIMILARITY, MAX_SIMILARITY)
                .unwrap_or(d.similarity),
            use_cache: b("useCache", d.use_cache),
            loners: enum_of(o.get("loners")).unwrap_or(d.loners),
            output_mode: enum_of(o.get("outputMode")).unwrap_or(d.output_mode),
            destination: o
                .get("destination")
                .and_then(Value::as_str)
                .map_or(d.destination, str::to_string),
            subfolders: b("subfolders", d.subfolders),
            thumb_size: int_in(o.get("thumbSize"), THUMB_MIN, THUMB_MAX).unwrap_or(d.thumb_size),
            theme: enum_of(o.get("theme")).unwrap_or(d.theme),
            extra: o
                .iter()
                .filter(|(k, _)| !KNOWN.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }

    /// The JSON object: the known fields, then the kept unknown keys.
    pub fn to_value(&self) -> Value {
        let mut o = Map::new();
        o.insert("recursive".into(), self.recursive.into());
        o.insert("similarity".into(), self.similarity.into());
        o.insert("useCache".into(), self.use_cache.into());
        o.insert(
            "loners".into(),
            serde_json::to_value(self.loners).unwrap_or(Value::Null),
        );
        o.insert("outputMode".into(), self.output_mode.as_str().into());
        o.insert("destination".into(), self.destination.clone().into());
        o.insert("subfolders".into(), self.subfolders.into());
        o.insert("thumbSize".into(), self.thumb_size.into());
        o.insert(
            "theme".into(),
            serde_json::to_value(self.theme).unwrap_or(Value::Null),
        );
        for (k, v) in &self.extra {
            o.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Value::Object(o)
    }

    /// Replaces out-of-range values with their defaults.
    pub fn sanitised(&self) -> Settings {
        let d = Settings::default();
        Settings {
            similarity: if (MIN_SIMILARITY..=MAX_SIMILARITY).contains(&self.similarity) {
                self.similarity
            } else {
                d.similarity
            },
            thumb_size: if (THUMB_MIN..=THUMB_MAX).contains(&self.thumb_size) {
                self.thumb_size
            } else {
                d.thumb_size
            },
            ..self.clone()
        }
    }

    /// Loads the file; any failure (missing, unreadable, not JSON) gives the
    /// defaults.
    pub fn load(path: &Path) -> Settings {
        let Ok(bytes) = fs::read(path) else {
            return Settings::default();
        };
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => Settings::from_value(&v),
            Err(_) => Settings::default(),
        }
    }

    /// Saves the sanitised settings atomically: written to `<name>.tmp`,
    /// flushed, then renamed over the original. Returns what was stored.
    pub fn save(&self, path: &Path) -> io::Result<Settings> {
        let clean = self.sanitised();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec_pretty(&clean.to_value()).map_err(io::Error::other)?;
        let mut tmp_name = path.as_os_str().to_owned();
        tmp_name.push(".tmp");
        let tmp = PathBuf::from(tmp_name);
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(&json)?;
            f.sync_all()?;
        }
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(clean)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_settings_survive_a_corrupt_file() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            Settings::load(&d.path().join("nope.json")),
            Settings::default()
        );
        let broken = d.path().join("broken.json");
        fs::write(&broken, "{not json at all").unwrap();
        assert_eq!(Settings::load(&broken), Settings::default());
        assert_eq!(Settings::from_value(&json!([1, 2])), Settings::default());
        let s = Settings::default();
        assert_eq!(s.similarity, 60);
        assert_eq!(s.thumb_size, 180);
    }

    #[test]
    fn test_settings_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("sub").join("settings.json");
        let mut extra = Map::new();
        extra.insert("windowState".into(), json!({"x": 1}));
        let s = Settings {
            recursive: false,
            similarity: 72,
            use_cache: false,
            loners: LonerRule::Together,
            output_mode: OutputMode::InPlace,
            destination: "D:\\out".into(),
            subfolders: true,
            thumb_size: 300,
            theme: Theme::System,
            extra,
        };
        assert_eq!(s.save(&path).unwrap(), s);
        assert_eq!(Settings::load(&path), s);
        assert!(!d.path().join("sub").join("settings.json.tmp").exists());
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"outputMode\": \"inPlace\""), "{text}");
        assert!(text.contains("windowState"), "unknown keys are kept");
        // A save that cannot happen leaves the old file intact.
        let blocker = d.path().join("file");
        fs::write(&blocker, "x").unwrap();
        assert!(s.save(&blocker.join("settings.json")).is_err());
        assert_eq!(Settings::load(&path), s);
    }

    #[test]
    fn test_settings_ignore_wrongly_typed_fields() {
        let good = json!({"recursive": false, "similarity": 80, "useCache": false,
            "loners": "omit", "outputMode": "move", "destination": "E:\\x",
            "subfolders": true, "thumbSize": 150, "theme": "light"});
        let full = Settings::from_value(&good);
        assert_eq!(full.similarity, 80);
        assert_eq!(full.loners, LonerRule::Omit);
        let wrong: [(&str, Value); 9] = [
            ("recursive", json!("yes")),
            ("similarity", json!("high")),
            ("useCache", json!(null)),
            ("loners", json!("drop")),
            ("outputMode", json!(1)),
            ("destination", json!(5)),
            ("subfolders", json!(1)),
            ("thumbSize", json!(150.5)),
            ("theme", json!("purple")),
        ];
        let d = Settings::default();
        for (key, bad) in wrong {
            let mut v = good.clone();
            v[key] = bad;
            let got = Settings::from_value(&v);
            let mut expected = full.clone();
            match key {
                "recursive" => expected.recursive = d.recursive,
                "similarity" => expected.similarity = d.similarity,
                "useCache" => expected.use_cache = d.use_cache,
                "loners" => expected.loners = d.loners,
                "outputMode" => expected.output_mode = d.output_mode,
                "destination" => expected.destination = d.destination.clone(),
                "subfolders" => expected.subfolders = d.subfolders,
                "thumbSize" => expected.thumb_size = d.thumb_size,
                _ => expected.theme = d.theme,
            }
            assert_eq!(got, expected, "{key}");
        }
    }

    #[test]
    fn test_threshold_is_clamped_to_the_slider_range() {
        for (k, v) in [
            ("similarity", 29),
            ("similarity", 96),
            ("similarity", 500),
            ("similarity", -20),
            ("thumbSize", 119),
            ("thumbSize", 361),
        ] {
            let mut m = Map::new();
            m.insert(k.to_string(), json!(v));
            assert_eq!(
                Settings::from_value(&Value::Object(m)),
                Settings::default(),
                "{k}={v}"
            );
        }
        let s = Settings::from_value(&json!({"similarity": 30, "thumbSize": 360}));
        assert_eq!((s.similarity, s.thumb_size), (30, 360));
        let s = Settings::from_value(&json!({"similarity": 95}));
        assert_eq!(s.similarity, 95);
        let bad = Settings {
            similarity: 5,
            thumb_size: 9999,
            ..Settings::default()
        };
        assert_eq!(bad.sanitised(), Settings::default());
    }
}
