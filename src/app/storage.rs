//! Per-user preferences and local crash copies. Through v0.1.5 all platforms
//! used the macOS location under HOME (or the temporary directory on Windows).

use super::Settings;
use crate::recovery::Recovery;
use std::{
    env, io,
    path::{Path, PathBuf},
};

pub(super) struct Storage {
    pub settings: PathBuf,
    recovery: PathBuf,
    legacy: PathBuf,
}

fn absolute(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub(super) fn current() -> Storage {
    // HOME isn't normally set in Windows Explorer. Use the same fallback as
    // the previous version for discovery only, so existing drafts still open.
    let home = env::home_dir().filter(|p| p.is_absolute());
    let old_base = absolute("HOME")
        .or_else(|| if cfg!(windows) { None } else { home.clone() })
        .unwrap_or_else(env::temp_dir);
    let legacy = old_base.join("Library/Application Support/Weave Office");
    if cfg!(windows) {
        let local = absolute("LOCALAPPDATA")
            .or_else(|| home.map(|p| p.join("AppData/Local")))
            .or_else(|| absolute("APPDATA"));
        Storage::windows(local, legacy)
    } else if cfg!(target_os = "linux") {
        Storage::linux(
            home.as_deref(),
            absolute("XDG_CONFIG_HOME"),
            absolute("XDG_STATE_HOME"),
            legacy,
        )
    } else {
        Storage::together(legacy.clone(), legacy)
    }
}

impl Storage {
    fn together(folder: PathBuf, legacy: PathBuf) -> Self {
        Self {
            settings: folder.join("settings.json"),
            recovery: folder.join("Recovery"),
            legacy,
        }
    }
    fn windows(local: Option<PathBuf>, legacy: PathBuf) -> Self {
        let folder = local
            .map(|root| root.join("Weave Office"))
            .unwrap_or_else(|| legacy.clone());
        Self::together(folder, legacy)
    }
    fn linux(
        home: Option<&Path>,
        config: Option<PathBuf>,
        state: Option<PathBuf>,
        legacy: PathBuf,
    ) -> Self {
        let config = config.or_else(|| home.map(|h| h.join(".config")));
        let state = state.or_else(|| home.map(|h| h.join(".local/state")));
        let settings = config
            .map(|p| p.join("weave-office"))
            .unwrap_or_else(|| legacy.clone())
            .join("settings.json");
        let recovery = state
            .map(|p| p.join("weave-office"))
            .unwrap_or_else(|| legacy.clone())
            .join("Recovery");
        Self {
            settings,
            recovery,
            legacy,
        }
    }
    pub fn load(&self) -> Settings {
        let bytes = match std::fs::read(&self.settings) {
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && self.settings.parent() != Some(&self.legacy) =>
            {
                std::fs::read(self.legacy.join("settings.json"))
            }
            other => other,
        };
        bytes
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn open_recovery(&self, override_dir: Option<PathBuf>) -> io::Result<Recovery> {
        if let Some(root) = override_dir {
            return Recovery::open(&root);
        }
        Recovery::open_with_previous(&self.recovery, Some(&self.legacy.join("Recovery")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_locations_do_not_depend_on_home_and_migrate_settings_once() {
        let root = tempfile::tempdir().unwrap();
        let local = root.path().join("AppData/Local");
        let legacy = root
            .path()
            .join("Temp/Library/Application Support/Weave Office");
        let old = legacy.join("settings.json");
        Settings {
            theme: "dark".into(),
            recent: vec![PathBuf::from("示例.md")],
            ..Default::default()
        }
        .save(&old)
        .unwrap();
        let paths = Storage::windows(Some(local.clone()), legacy);
        assert_eq!(paths.settings, local.join("Weave Office/settings.json"));
        assert_eq!(paths.recovery, local.join("Weave Office/Recovery"));
        let mut loaded = paths.load();
        assert_eq!(loaded.theme, "dark");
        assert_eq!(loaded.recent, [PathBuf::from("示例.md")]);
        loaded.theme = "light".into();
        loaded.save(&paths.settings).unwrap();
        assert_eq!(paths.load().theme, "light");
        assert!(old.is_file());
    }

    #[test]
    fn linux_uses_separate_configuration_and_state_roots_and_honors_explicit_recovery() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let legacy = home.join("Library/Application Support/Weave Office");
        let paths = Storage::linux(Some(home), None, None, legacy.clone());
        assert_eq!(
            paths.settings,
            home.join(".config/weave-office/settings.json")
        );
        assert_eq!(
            paths.recovery,
            home.join(".local/state/weave-office/Recovery")
        );
        let custom = Storage::linux(
            Some(home),
            Some(home.join("config")),
            Some(home.join("state")),
            legacy,
        );
        assert_eq!(
            custom.settings,
            home.join("config/weave-office/settings.json")
        );
        assert_eq!(custom.recovery, home.join("state/weave-office/Recovery"));
        let override_root = home.join("explicit");
        let recovery = custom.open_recovery(Some(override_root.clone())).unwrap();
        assert_eq!(recovery.dir().parent(), Some(override_root.as_path()));
        assert!(!custom.recovery.exists());
    }
}
