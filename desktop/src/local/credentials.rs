use super::{settings_path, Settings};
use keyring_core::{Entry, Error};
use std::cell::OnceCell;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::Arc;

const SERVICE: &str = "OpenFax SIP";

trait CredentialStore {
    fn get(&self, id: &str) -> io::Result<Option<String>>;
    fn set(&self, id: &str, password: &str) -> io::Result<()>;
    fn delete(&self, id: &str) -> io::Result<()>;
}

#[derive(Default)]
struct SystemStore(OnceCell<keyring_core::Result<Arc<keyring_core::CredentialStore>>>);

impl SystemStore {
    fn entry(&self, id: &str) -> keyring_core::Result<Entry> {
        let store = self.0.get_or_init(|| {
            #[cfg(windows)]
            return Ok(windows_native_keyring_store::Store::new()?);
            #[cfg(target_os = "linux")]
            return Ok(zbus_secret_service_keyring_store::Store::new()?);
            #[cfg(not(any(windows, target_os = "linux")))]
            Err(Error::NoDefaultStore)
        });
        let store = store.as_ref().map_err(|_| Error::NoDefaultStore)?;
        #[cfg(windows)]
        return Entry::new_in_store_with_modifiers(
            store,
            SERVICE,
            id,
            &std::collections::HashMap::from([("persistence", "local")]),
        );
        #[cfg(not(windows))]
        Entry::new_in_store(store, SERVICE, id)
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl CredentialStore for SystemStore {
    fn get(&self, id: &str) -> io::Result<Option<String>> {
        match self.entry(id).and_then(|entry| entry.get_password()) {
            Ok(password) => Ok(Some(password)),
            Err(Error::NoEntry) => Ok(None),
            Err(_) => Err(io::Error::other(
                "Could not read the system credential store",
            )),
        }
    }

    fn set(&self, id: &str, password: &str) -> io::Result<()> {
        self.entry(id)
            .and_then(|entry| entry.set_password(password))
            .map_err(|_| io::Error::other("Could not write to the system credential store"))
    }

    fn delete(&self, id: &str) -> io::Result<()> {
        match self.entry(id).and_then(|entry| entry.delete_credential()) {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(_) => Err(io::Error::other("Could not remove the system credential")),
        }
    }
}

fn new_id() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

impl Settings {
    pub(crate) fn load_passwords(&mut self) -> bool {
        self.load_passwords_from(&SystemStore::default())
    }

    fn load_passwords_from(&mut self, store: &impl CredentialStore) -> bool {
        let mut complete = true;
        for endpoint in &mut self.endpoints {
            if let Some(id) = endpoint
                .credential_id
                .as_deref()
                .filter(|_| !endpoint.session_only)
            {
                if let Some(password) = valid_id(id).then(|| store.get(id).ok().flatten()).flatten()
                {
                    endpoint.password = password;
                } else {
                    complete = false;
                }
            }
        }
        complete
    }

    pub(crate) fn has_saved_passwords(&self) -> bool {
        self.endpoints
            .iter()
            .any(|endpoint| endpoint.credential_id.is_some() && !endpoint.session_only)
    }

    /// Returns whether obsolete credentials could be removed after committing settings.
    pub(crate) fn save(&mut self) -> io::Result<bool> {
        self.save_to(&settings_path()?, &SystemStore::default())
    }

    fn save_to(&mut self, path: &Path, store: &impl CredentialStore) -> io::Result<bool> {
        let parent = path.parent().expect("settings path has a parent");
        fs::create_dir_all(parent)?;
        let mut name = path.file_name().expect("settings file name").to_os_string();
        name.push(".lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(parent.join(name))?;
        lock.lock()?;

        let previous = match Settings::read(path) {
            Ok(settings) => settings,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                ) =>
            {
                Settings::default()
            }
            Err(error) => return Err(error),
        };
        let previous_ids: HashSet<_> = previous
            .endpoints
            .iter()
            .filter_map(|endpoint| endpoint.credential_id.as_deref())
            .filter(|id| valid_id(id))
            .collect();
        let mut next = self.clone();
        let mut staged = Vec::new();
        // Commit references only after staging the new entries. Leave the old credentials
        // available until the atomic configuration replacement has succeeded.
        let result = (|| {
            for endpoint in &mut next.endpoints {
                if endpoint.session_only
                    || (endpoint.password_changed && endpoint.password.is_empty())
                {
                    endpoint.credential_id = None;
                } else if !endpoint.password.is_empty()
                    && (endpoint.password_changed || endpoint.credential_id.is_none())
                {
                    let id = new_id()?;
                    staged.push(id.clone());
                    store.set(&id, &endpoint.password)?;
                    endpoint.credential_id = Some(id);
                } else if let Some(id) = &endpoint.credential_id {
                    if !previous_ids.contains(id.as_str()) {
                        return Err(io::Error::other("A saved password reference changed. Reopen OpenFax or re-enter the password"));
                    }
                }
                endpoint.password_changed = false;
            }
            next.write(path)
        })();
        if let Err(error) = result {
            for id in staged {
                let _ = store.delete(&id);
            }
            return Err(error);
        }
        let retained: HashSet<_> = next
            .endpoints
            .iter()
            .filter_map(|endpoint| endpoint.credential_id.as_deref())
            .collect();
        let mut cleanup_complete = true;
        for id in previous_ids.difference(&retained) {
            cleanup_complete &= store.delete(id).is_ok();
        }
        *self = next;
        Ok(cleanup_complete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Endpoint;
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[derive(Default)]
    struct MemoryStore(RefCell<HashMap<String, String>>);

    impl CredentialStore for MemoryStore {
        fn get(&self, id: &str) -> io::Result<Option<String>> {
            Ok(self.0.borrow().get(id).cloned())
        }

        fn set(&self, id: &str, password: &str) -> io::Result<()> {
            if password == "fail-write" {
                return Err(io::Error::other("simulated store failure"));
            }
            self.0.borrow_mut().insert(id.into(), password.into());
            Ok(())
        }

        fn delete(&self, id: &str) -> io::Result<()> {
            self.0.borrow_mut().remove(id);
            Ok(())
        }
    }

    fn endpoint(password: &str) -> Endpoint {
        Endpoint {
            password: password.into(),
            password_changed: true,
            ..Endpoint::default()
        }
    }

    #[test]
    #[ignore = "requires an available, unlocked OS credential store"]
    fn system_store_round_trip() -> io::Result<()> {
        let id = new_id()?;
        let store = SystemStore::default();
        let result = store
            .set(&id, "synthetic-test-password")
            .and_then(|()| SystemStore::default().get(&id));
        let removal = store.delete(&id);
        assert_eq!(result?.as_deref(), Some("synthetic-test-password"));
        removal?;
        assert!(SystemStore::default().get(&id)?.is_none());
        Ok(())
    }

    #[test]
    fn persists_reference_and_keeps_session_only_password_in_memory() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let store = MemoryStore::default();
        fs::write(
            &path,
            r#"{"version":"0.3.0","endpoints":[{"password":"retired-plaintext"}]}"#,
        )
        .unwrap();
        let mut settings = Settings::read(&path).unwrap();
        assert!(settings.endpoints[0].password.is_empty());
        settings.endpoints[0] = endpoint("example-secret");
        assert!(settings.save_to(&path, &store).unwrap());
        let json = fs::read_to_string(&path).unwrap();
        assert!(json.contains("credential_id"));
        assert!(!json.contains("retired-plaintext"));
        assert!(!json.contains("example-secret"));
        let mut loaded = Settings::read(&path).unwrap();
        assert!(loaded.load_passwords_from(&store));
        assert_eq!(loaded.endpoints[0].password, "example-secret");

        loaded.endpoints[0].session_only = true;
        assert!(loaded.save_to(&path, &store).unwrap());
        assert_eq!(loaded.endpoints[0].password, "example-secret");
        assert!(store.0.borrow().is_empty());
        let reopened = Settings::read(&path).unwrap();
        assert!(!reopened.has_saved_passwords());
        assert!(reopened.endpoints[0].session_only);
        assert!(reopened.endpoints[0].password.is_empty());
    }

    #[test]
    fn failed_save_keeps_previous_settings_and_cleans_staged_credentials() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let store = MemoryStore::default();
        let mut settings = Settings::default();
        settings.endpoints.push(endpoint("original-secret"));
        settings.save_to(&path, &store).unwrap();
        let original = fs::read(&path).unwrap();
        let mut stale = Settings::read(&path).unwrap();

        settings.endpoints[0].password = "replacement-secret".into();
        settings.endpoints[0].password_changed = true;
        settings.endpoints.push(endpoint("fail-write"));
        assert!(settings.save_to(&path, &store).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(stale.load_passwords_from(&store));
        assert_eq!(stale.endpoints[0].password, "original-secret");
        assert_eq!(store.0.borrow().len(), 1);

        settings.endpoints.pop();
        assert!(settings.save_to(&path, &store).unwrap());
        assert!(stale.save_to(&path, &store).is_err());
        assert_eq!(store.0.borrow().len(), 1);
        settings.endpoints.clear();
        assert!(settings.save_to(&path, &store).unwrap());
        assert!(store.0.borrow().is_empty());
    }
}
