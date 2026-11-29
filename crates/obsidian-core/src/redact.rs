// SPDX-License-Identifier: Apache-2.0

//! Hides secrets in command lines before they're shown, stored or exported.
//!
//! Command lines often contain passwords and tokens (`mysql -pHunter2`,
//! `curl -H "Authorization: Bearer …"`). Obsidian replaces the obvious ones
//! with `[REDACTED]`. This can't catch everything, so it's a safety net, not a
//! guarantee.

use crate::bytes::ByteString;
use crate::event::RawEvent;
use crate::process::SnapshotProcess;

/// What a hidden value is replaced with.
pub const REDACTED: &str = "[REDACTED]";

/// Option names whose value is a secret, as in `--password=x` or `--password x`.
const SECRET_OPTIONS: &[&str] = &[
    "password",
    "passwd",
    "pass",
    "token",
    "secret",
    "api-key",
    "apikey",
    "access-key",
    "secret-key",
    "client-secret",
    "auth",
    "private-key",
    "passphrase",
];

/// Words that mark a `KEY=value` argument as secret, e.g. `DB_PASSWORD=x`.
const SECRET_WORDS: &[&str] = &[
    "PASSWORD",
    "PASSWD",
    "SECRET",
    "TOKEN",
    "APIKEY",
    "API_KEY",
    "PRIVATE_KEY",
];

/// Programs where `-pVALUE` (no space) is a password.
const DASH_P_PASSWORD: &[&str] = &[
    "mysql",
    "mysqldump",
    "mariadb",
    "mariadb-dump",
    "mysqladmin",
];

/// HTTP headers whose value is a credential.
const SECRET_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "x-api-key",
    "x-auth-token",
];

/// Returns `args` with secrets replaced.
pub fn redact_args(args: &[ByteString]) -> Vec<ByteString> {
    let program = args
        .first()
        .map(|a| {
            String::from_utf8_lossy(a.as_bytes())
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned()
        })
        .unwrap_or_default();
    let mut out = Vec::with_capacity(args.len());
    let mut hide_next = false;
    for arg in args {
        if hide_next {
            out.push(ByteString::from(REDACTED));
            hide_next = false;
            continue;
        }
        let text = String::from_utf8_lossy(arg.as_bytes());
        let (redacted, next) = redact_one(&text, &program);
        hide_next = next;
        out.push(match redacted {
            Some(r) => ByteString::from(r.as_str()),
            None => arg.clone(),
        });
    }
    out
}

/// Redacts the arguments of an exec event in place.
pub fn redact_event(event: &mut RawEvent) {
    if let RawEvent::Exec(exec) = event {
        exec.args = redact_args(&exec.args);
    }
}

/// Redacts the arguments of a process found at startup in place.
pub fn redact_snapshot(process: &mut SnapshotProcess) {
    process.args = redact_args(&process.args);
}

/// Redacts one argument. Returns the replacement (if any) and whether the
/// *next* argument is a secret value.
fn redact_one(arg: &str, program: &str) -> (Option<String>, bool) {
    // --password=x, --db-password=x, -password=x
    if let Some(stripped) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) {
        let (name, value) = match stripped.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (stripped, None),
        };
        if is_secret_option(name) {
            return match value {
                Some(_) => (
                    Some(format!(
                        "{}={REDACTED}",
                        &arg[..arg.len() - value.unwrap().len() - 1]
                    )),
                    false,
                ),
                // --password x: the value is the next argument.
                None => (None, arg.starts_with("--") || name.len() > 1),
            };
        }
    }
    // mysql -pSecret
    if DASH_P_PASSWORD.contains(&program)
        && let Some(value) = arg.strip_prefix("-p")
        && !value.is_empty()
    {
        return (Some(format!("-p{REDACTED}")), false);
    }
    // Authorization: Bearer xyz (as a curl/wget header value)
    if let Some((name, _)) = arg.split_once(':')
        && SECRET_HEADERS.contains(&name.trim().to_ascii_lowercase().as_str())
    {
        return (Some(format!("{name}: {REDACTED}")), false);
    }
    // DB_PASSWORD=x
    if let Some((key, _)) = arg.split_once('=')
        && !key.is_empty()
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && SECRET_WORDS
            .iter()
            .any(|word| key.to_ascii_uppercase().contains(word))
    {
        return (Some(format!("{key}={REDACTED}")), false);
    }
    // https://user:password@host
    if let Some(redacted) = redact_url_password(arg) {
        return (Some(redacted), false);
    }
    (None, false)
}

fn is_secret_option(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    SECRET_OPTIONS.iter().any(|secret| {
        name == *secret
            || name.ends_with(&format!("-{secret}"))
            || name.ends_with(&format!("_{secret}"))
    })
}

/// Hides the password in `scheme://user:password@host…`, anywhere in the argument.
fn redact_url_password(arg: &str) -> Option<String> {
    let scheme_end = arg.find("://")? + 3;
    let rest = &arg[scheme_end..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let at = authority.rfind('@')?;
    let colon = authority[..at].find(':')?;
    Some(format!(
        "{}{}:{REDACTED}{}",
        &arg[..scheme_end],
        &authority[..colon],
        &arg[scheme_end + at..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redact(args: &[&str]) -> Vec<String> {
        let args: Vec<ByteString> = args.iter().map(|a| ByteString::from(*a)).collect();
        redact_args(&args).iter().map(ToString::to_string).collect()
    }

    #[test]
    fn hides_option_values() {
        assert_eq!(
            redact(&["app", "--password=hunter2"]),
            ["app", "--password=[REDACTED]"]
        );
        assert_eq!(
            redact(&["app", "--password", "hunter2", "-v"]),
            ["app", "--password", "[REDACTED]", "-v"]
        );
        assert_eq!(
            redact(&["app", "--db-password=x"]),
            ["app", "--db-password=[REDACTED]"]
        );
        assert_eq!(
            redact(&["app", "--api-key", "abc"]),
            ["app", "--api-key", "[REDACTED]"]
        );
        assert_eq!(
            redact(&["app", "--Token=abc"]),
            ["app", "--Token=[REDACTED]"]
        );
    }

    #[test]
    fn hides_mysql_dash_p_only_for_mysql() {
        assert_eq!(
            redact(&["/usr/bin/mysql", "-uroot", "-phunter2"]),
            ["/usr/bin/mysql", "-uroot", "-p[REDACTED]"]
        );
        assert_eq!(redact(&["mysql", "-p"]), ["mysql", "-p"]);
        assert_eq!(redact(&["mkdir", "-pv", "dir"]), ["mkdir", "-pv", "dir"]);
    }

    #[test]
    fn hides_auth_headers() {
        assert_eq!(
            redact(&["curl", "-H", "Authorization: Bearer abc.def", "https://x"]),
            ["curl", "-H", "Authorization: [REDACTED]", "https://x"]
        );
        assert_eq!(
            redact(&["curl", "-H", "Accept: text/html"]),
            ["curl", "-H", "Accept: text/html"]
        );
    }

    #[test]
    fn hides_secret_assignments() {
        assert_eq!(
            redact(&["env", "DB_PASSWORD=x", "PATH=/bin"]),
            ["env", "DB_PASSWORD=[REDACTED]", "PATH=/bin"]
        );
        assert_eq!(
            redact(&["env", "GITHUB_TOKEN=ghp_x"]),
            ["env", "GITHUB_TOKEN=[REDACTED]"]
        );
    }

    #[test]
    fn hides_url_passwords() {
        assert_eq!(
            redact(&["git", "clone", "https://me:s3cret@example.com/repo.git"]),
            ["git", "clone", "https://me:[REDACTED]@example.com/repo.git"]
        );
        assert_eq!(
            redact(&["curl", "https://example.com/a@b"]),
            ["curl", "https://example.com/a@b"]
        );
        assert_eq!(
            redact(&["curl", "https://me@example.com"]),
            ["curl", "https://me@example.com"]
        );
    }

    #[test]
    fn leaves_ordinary_commands_alone() {
        for args in [
            &["ls", "-la", "/tmp"][..],
            &["cc", "-O2", "-o", "out", "main.c"],
            &["git", "commit", "-m", "pass tests"],
        ] {
            assert_eq!(redact(args), args);
        }
    }
}
