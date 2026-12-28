//! Small things the interface keeps on this device only, inside the encrypted database: the chat
//! backgrounds and their pictures (app/src/lib/chatBackground.ts). The core never reads them,
//! syncs them or sends them anywhere; they go with the account's data.

use super::Inner;
use crate::error::{CoreError, Result};

/// The largest value (a picture as a data URL).
const MAX_LEN: usize = 4 * 1024 * 1024;

/// Kept apart from the core's own entries.
fn entry(key: &str) -> Result<String> {
    let ok = !key.is_empty() && key.len() <= 128 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-:.".contains(&b));
    if !ok {
        return Err(CoreError::invalid("invalid key"));
    }
    Ok(format!("ui:{key}"))
}

impl Inner {
    pub fn local_ui_get(&self, key: &str) -> Result<Option<String>> {
        let value = self.db.borrow().kv_get(&entry(key)?)?;
        Ok(value.and_then(|v| String::from_utf8(v).ok()))
    }

    /// `None` removes it.
    pub fn local_ui_set(&self, key: &str, value: Option<&str>) -> Result<()> {
        let key = entry(key)?;
        match value {
            Some(v) if v.len() > MAX_LEN => Err(CoreError::invalid("value too large")),
            Some(v) => self.db.borrow().kv_set(&key, v.as_bytes()),
            None => self.db.borrow().kv_delete(&key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::entry;

    #[test]
    fn entries_stay_in_their_own_namespace() {
        assert_eq!(entry("chat_background:a-1").unwrap(), "ui:chat_background:a-1");
        for bad in ["", "a b", "a/b", "ü"] {
            assert!(entry(bad).is_err(), "{bad}");
        }
        assert!(entry(&"a".repeat(129)).is_err());
    }
}
