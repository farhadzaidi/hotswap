//! The Secret Service, reached over the D-Bus session bus. The connection is made on first use and kept,
//! but a failed or lost one is not: the next access connects again. At login the daemon can start before
//! the bus or the Secret Service is ready, and a failure kept for the process's life would lock it out of
//! the vault key until it restarts.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keyring_core::CredentialStore;
pub(super) use keyring_core::Error;

/// A connection to a store, or why there is none.
type Connected = Result<Arc<CredentialStore>, Error>;

/// The process's one connection to the Secret Service.
#[cfg_attr(test, expect(dead_code, reason = "unit tests never reach the real store"))]
static SECRET_SERVICE: Connection<fn() -> Connected> = Connection::new(|| {
    let store: Arc<CredentialStore> = zbus_secret_service_keyring_store::Store::new()?;
    Ok(store)
});

/// An item in the Secret Service.
pub(super) type Entry = StoreEntry<'static>;

/// The Secret Service's entry for an item.
#[cfg_attr(test, expect(dead_code, reason = "unit tests never reach the real store"))]
pub(super) fn entry(service: &str, account: &str) -> Result<Entry, Error> {
    SECRET_SERVICE.entry(service, account)
}

/// A store connection made on demand, kept while it works, and dropped once it fails.
pub(super) struct Connection<C> {
    connect: C,
    current: Slot,
}

impl<C: Fn() -> Connected> Connection<C> {
    pub(super) const fn new(connect: C) -> Self {
        Self {
            connect,
            current: Slot(Mutex::new(None)),
        }
    }

    /// The entry for an item, connecting first when there is no connection.
    pub(super) fn entry(&self, service: &str, account: &str) -> Result<StoreEntry<'_>, Error> {
        let store = self.store()?;
        let built = store.build(service, account, None);
        if let Err(error) = &built {
            self.current.forget_on(error, &store);
        }
        Ok(StoreEntry {
            inner: built?,
            store,
            slot: &self.current,
        })
    }

    /// The connection, or `NoDefaultStore` when none can be made: with no session bus or no Secret Service,
    /// as on a server, there is no store, as the Keychain's and Credential Manager's setup report it.
    fn store(&self) -> Connected {
        // Connecting under the lock keeps callers that arrive together to one connection attempt.
        let mut current = self.current.lock();
        if let Some(store) = current.as_ref() {
            return Ok(Arc::clone(store));
        }
        let store = (self.connect)().map_err(|_| Error::NoDefaultStore)?;
        *current = Some(Arc::clone(&store));
        Ok(store)
    }
}

/// The connection in use, if any.
struct Slot(Mutex<Option<Arc<CredentialStore>>>);

impl Slot {
    fn lock(&self) -> MutexGuard<'_, Option<Arc<CredentialStore>>> {
        // The slot holds only a connection, which a panicking holder can't leave half-changed.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops `store` when `error` means its connection is gone. A newer connection is left alone.
    fn forget_on(&self, error: &Error, store: &Arc<CredentialStore>) {
        if !connection_lost(error) {
            return;
        }
        let mut current = self.lock();
        if current.as_ref().is_some_and(|kept| Arc::ptr_eq(kept, store)) {
            *current = None;
        }
    }
}

/// Whether an error means the connection is unusable. The Secret Service store reports a closed bus, a
/// vanished service, or an expired session as a platform failure; a locked item or a dismissed prompt
/// comes as refused access, which a new connection wouldn't fix.
fn connection_lost(error: &Error) -> bool {
    matches!(error, Error::PlatformFailure(_))
}

/// An item in the store, tied to the connection that made it.
pub(super) struct StoreEntry<'a> {
    inner: keyring_core::Entry,
    store: Arc<CredentialStore>,
    slot: &'a Slot,
}

impl StoreEntry<'_> {
    pub(super) fn get_secret(&self) -> Result<Vec<u8>, Error> {
        self.checked(self.inner.get_secret())
    }

    pub(super) fn set_secret(&self, secret: &[u8]) -> Result<(), Error> {
        self.checked(self.inner.set_secret(secret))
    }

    pub(super) fn delete_credential(&self) -> Result<(), Error> {
        self.checked(self.inner.delete_credential())
    }

    fn checked<T>(&self, result: Result<T, Error>) -> Result<T, Error> {
        if let Err(error) = &result {
            self.slot.forget_on(error, &self.store);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keyring_core::mock;

    use super::*;

    const SERVICE: &str = "hotswap";
    const ACCOUNT: &str = "vault-key";
    const SECRET: &[u8] = b"key";

    fn bus_closed() -> Error {
        Error::PlatformFailure("the bus closed".into())
    }

    fn mock_store() -> Connected {
        let store: Arc<CredentialStore> = mock::Store::new()?;
        Ok(store)
    }

    /// A connection to mock stores that counts its attempts and fails the first `failures` of them.
    fn counted(failures: usize) -> (Arc<AtomicUsize>, Connection<impl Fn() -> Connected>) {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let connection = Connection::new(move || {
            if counter.fetch_add(1, Ordering::SeqCst) < failures {
                Err(bus_closed())
            } else {
                mock_store()
            }
        });
        (attempts, connection)
    }

    fn fail_next_call(entry: &StoreEntry<'_>, error: Error) {
        let cred: &mock::Cred = entry.inner.as_any().downcast_ref().unwrap();
        cred.set_error(error);
    }

    #[test]
    fn a_failed_connection_is_tried_again_on_the_next_access() {
        let (attempts, connection) = counted(1);
        assert!(connection.entry(SERVICE, ACCOUNT).is_err());
        let entry = connection.entry(SERVICE, ACCOUNT).unwrap();
        entry.set_secret(SECRET).unwrap();
        assert_eq!(entry.get_secret().unwrap(), SECRET);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_store_that_cannot_be_reached_is_no_store_at_all() {
        let (_, connection) = counted(1);
        assert!(matches!(connection.entry(SERVICE, ACCOUNT), Err(Error::NoDefaultStore)));
    }

    #[test]
    fn a_store_that_refuses_a_delete_says_so() {
        let (_, connection) = counted(0);
        let entry = connection.entry(SERVICE, ACCOUNT).unwrap();
        entry.set_secret(SECRET).unwrap();
        fail_next_call(&entry, Error::NoStorageAccess("the collection is locked".into()));
        assert!(matches!(entry.delete_credential(), Err(Error::NoStorageAccess(_))));
    }

    #[test]
    fn a_working_connection_is_kept() {
        let (attempts, connection) = counted(0);
        connection.entry(SERVICE, ACCOUNT).unwrap().set_secret(SECRET).unwrap();
        assert_eq!(
            connection.entry(SERVICE, ACCOUNT).unwrap().get_secret().unwrap(),
            SECRET
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_lost_connection_is_dropped_and_the_next_access_connects_again() {
        let (attempts, connection) = counted(0);
        let entry = connection.entry(SERVICE, ACCOUNT).unwrap();
        fail_next_call(&entry, bus_closed());
        assert!(entry.get_secret().is_err());
        assert!(matches!(
            connection.entry(SERVICE, ACCOUNT).unwrap().get_secret(),
            Err(Error::NoEntry)
        ));
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn refused_access_keeps_the_connection() {
        let (attempts, connection) = counted(0);
        let entry = connection.entry(SERVICE, ACCOUNT).unwrap();
        entry.set_secret(SECRET).unwrap();
        fail_next_call(&entry, Error::NoStorageAccess("the collection is locked".into()));
        assert!(entry.get_secret().is_err());
        assert_eq!(
            connection.entry(SERVICE, ACCOUNT).unwrap().get_secret().unwrap(),
            SECRET
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failure_on_an_old_connection_leaves_the_newer_one() {
        let (attempts, connection) = counted(0);
        let old = connection.entry(SERVICE, ACCOUNT).unwrap();
        fail_next_call(&old, bus_closed());
        assert!(old.get_secret().is_err());
        let newer = connection.entry(SERVICE, ACCOUNT).unwrap();
        newer.set_secret(SECRET).unwrap();
        fail_next_call(&old, bus_closed());
        assert!(old.get_secret().is_err());
        assert_eq!(
            connection.entry(SERVICE, ACCOUNT).unwrap().get_secret().unwrap(),
            SECRET
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }
}
