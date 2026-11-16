//! A wrapper that keeps secrets out of output and wipes them from memory.

use std::fmt;

use serde::{Deserialize, Deserializer};
use zeroize::Zeroize;

/// A secret value, such as a token. It prints as `Secret([redacted])` and is wiped when dropped.
#[derive(Clone)]
pub struct Secret<T: Zeroize>(T);

impl<T: Zeroize> Secret<T> {
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// The secret itself. Callers keep it out of logs, errors, and process arguments.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T: Zeroize> From<T> for Secret<T> {
    fn from(value: T) -> Self {
        Self(value)
    }
}

/// Reading a secret from a file or a message keeps it wrapped from the start. There is no `Serialize`:
/// writing one out is always an explicit `expose`.
impl<'de, T: Zeroize + Deserialize<'de>> Deserialize<'de> for Secret<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self)
    }
}

impl<T: Zeroize> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

impl<T: Zeroize> Drop for Secret<T> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_hides_the_value() {
        let secret = Secret::new(String::from("sk-ant-token"));
        assert_eq!(format!("{secret:?}"), "Secret([redacted])");
    }

    #[test]
    fn a_struct_holding_a_secret_debug_prints_without_it() {
        #[derive(Debug)]
        #[allow(dead_code)]
        struct Login {
            token: Secret<String>,
        }
        let login = Login {
            token: Secret::new("sk-ant-token".into()),
        };
        assert!(!format!("{login:?}").contains("sk-ant"));
    }

    #[test]
    fn the_value_is_reachable_on_purpose() {
        let secret = Secret::from(vec![1u8, 2, 3]);
        assert_eq!(secret.expose(), &[1, 2, 3]);
    }

    #[test]
    fn a_secret_reads_from_json_as_its_value() {
        let secret: Secret<String> = serde_json::from_str("\"sk-ant-token\"").unwrap();
        assert_eq!(secret.expose(), "sk-ant-token");
    }

    #[test]
    fn dropping_wipes_the_value() {
        use std::cell::Cell;
        use std::rc::Rc;

        // Memory can't be inspected after a drop, so the value records that it was wiped.
        struct Probe(Rc<Cell<bool>>);
        impl Zeroize for Probe {
            fn zeroize(&mut self) {
                self.0.set(true);
            }
        }

        let wiped = Rc::new(Cell::new(false));
        drop(Secret::new(Probe(Rc::clone(&wiped))));
        assert!(wiped.get());
    }
}
