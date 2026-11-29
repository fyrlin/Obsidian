// SPDX-License-Identifier: Apache-2.0

//! User names for user IDs, so the UI can show `nyx` instead of `1000`.

use std::collections::HashMap;

/// A map from user ID to user name.
#[derive(Clone, Debug, Default)]
pub struct UserNames(HashMap<u32, String>);

impl UserNames {
    /// Reads `/etc/passwd`. Users from network directories (LDAP and so on)
    /// aren't listed there; they show up as plain IDs.
    pub fn load() -> Self {
        std::fs::read_to_string("/etc/passwd")
            .map(|passwd| Self::parse(&passwd))
            .unwrap_or_default()
    }

    /// Parses the `/etc/passwd` format: `name:password:uid:gid:…`.
    pub fn parse(passwd: &str) -> Self {
        let names = passwd
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| {
                let mut fields = line.split(':');
                let name = fields.next()?;
                let uid = fields.nth(1)?.parse().ok()?;
                Some((uid, name.to_owned()))
            })
            .collect();
        Self(names)
    }

    /// All known users, by ID.
    pub fn to_map(&self) -> std::collections::BTreeMap<u32, String> {
        self.0
            .iter()
            .map(|(&uid, name)| (uid, name.clone()))
            .collect()
    }

    /// Whether no users are known.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The user ID for a name, if known.
    pub fn uid_of(&self, name: &str) -> Option<u32> {
        self.0
            .iter()
            .find(|(_, n)| n.as_str() == name)
            .map(|(&uid, _)| uid)
    }

    /// The name for a user ID, if known.
    pub fn get(&self, uid: u32) -> Option<&str> {
        self.0.get(&uid).map(String::as_str)
    }
}

impl FromIterator<(u32, String)> for UserNames {
    fn from_iter<I: IntoIterator<Item = (u32, String)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_passwd() {
        let users = UserNames::parse(
            "root:x:0:0::/root:/bin/bash\n# comment\nnyx:x:1000:1000:Nyx:/home/nyx:/bin/zsh\nbroken\n",
        );
        assert_eq!(users.get(0), Some("root"));
        assert_eq!(users.get(1000), Some("nyx"));
        assert_eq!(users.get(5), None);
    }
}
