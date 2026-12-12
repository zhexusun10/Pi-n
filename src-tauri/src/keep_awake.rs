//! A device-local preference, independent of project settings and webview lifetime.
use pi_n_host::keep_awake::Guard;
use std::{fs, io, path::PathBuf, sync::Mutex};

pub(crate) struct KeepAwake {
    marker: PathBuf,
    guard: Option<Guard>,
}

#[derive(serde::Serialize)]
pub(crate) struct Status {
    enabled: bool,
    active: bool,
}

impl KeepAwake {
    pub(crate) fn load(dir: PathBuf) -> Mutex<Self> {
        let marker = dir.join("keep-screen-on");
        let guard = if marker.is_file() {
            Guard::acquire()
                .map_err(|error| eprintln!("[Pi^n] Cannot keep the screen on: {error}"))
                .ok()
        } else {
            None
        };
        Mutex::new(Self { marker, guard })
    }

    fn status(&self) -> io::Result<Status> {
        Ok(Status {
            enabled: self.guard.is_some() || self.marker.try_exists()?,
            active: self.guard.is_some(),
        })
    }

    fn set(&mut self, enabled: bool) -> io::Result<()> {
        if enabled {
            if self.guard.is_none() {
                // Acquire before persisting; a failed save drops the new guard.
                let guard = Guard::acquire()?;
                if !self.marker.is_file() {
                    fs::create_dir_all(self.marker.parent().unwrap())?;
                    fs::File::create_new(&self.marker)?;
                }
                self.guard = Some(guard);
            }
        } else {
            match fs::remove_file(&self.marker) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
            self.guard = None;
        }
        Ok(())
    }
}

#[tauri::command]
pub(crate) fn keep_awake_status(
    state: tauri::State<'_, Mutex<KeepAwake>>,
) -> Result<Status, String> {
    let setting = state.lock().map_err(|e| e.to_string())?;
    setting.status().map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) fn set_keep_awake(
    state: tauri::State<'_, Mutex<KeepAwake>>,
    enabled: bool,
) -> Result<(), String> {
    let mut setting = state.lock().map_err(|e| e.to_string())?;
    setting.set(enabled).map_err(|e| e.to_string())
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    use super::*;

    #[test]
    fn keep_awake_is_opt_in_and_restores_only_the_saved_choice() {
        let dir = tempfile::tempdir().unwrap();
        let load = || KeepAwake::load(dir.path().to_owned()).into_inner().unwrap();
        let mut setting = load();
        assert!(!setting.status().unwrap().enabled);
        setting.set(true).unwrap();
        assert!(setting.status().unwrap().active);
        drop(setting);
        let mut restored = load();
        assert!(restored.status().unwrap().active);
        restored.set(false).unwrap();
        assert!(!restored.status().unwrap().active);
        assert!(!load().status().unwrap().enabled);
    }

    #[test]
    fn keep_awake_releases_new_request_when_persistence_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut setting = KeepAwake::load(dir.path().to_owned()).into_inner().unwrap();
        fs::create_dir(&setting.marker).unwrap();
        assert!(setting.set(true).is_err());
        assert!(setting.guard.is_none());
    }
}
