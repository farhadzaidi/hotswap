//! Names for new accounts.

use crate::model::AccountName;

/// A name for a new account: from its display name, else the part of its email before `@`, else
/// `account`. It is lowercased and keeps only `a-z` and `0-9`. A taken or reserved name gets `2`, then `3`,
/// and so on.
pub fn new_name(
    display_name: Option<&str>,
    email: Option<&str>,
    is_taken: impl Fn(&AccountName) -> bool,
) -> AccountName {
    let local_part = email.and_then(|email| email.split('@').next());
    let base = [display_name, local_part]
        .into_iter()
        .flatten()
        .map(simplify)
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| String::from("account"));

    let mut name = AccountName::from_valid(base.clone());
    let mut suffix = 2u64;
    while is_taken(&name) || name.is_reserved() {
        name = AccountName::from_valid(format!("{base}{suffix}"));
        suffix += 1;
    }
    name
}

fn simplify(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(display: Option<&str>, email: Option<&str>, taken: &[&str]) -> String {
        new_name(display, email, |name| taken.contains(&name.as_str())).to_string()
    }

    #[test]
    fn the_display_name_is_lowercased_and_simplified() {
        assert_eq!(name(Some("Jane Doe-Smith 2"), Some("x@y.com"), &[]), "janedoesmith2");
    }

    #[test]
    fn without_a_display_name_the_email_before_the_at_sign_is_used() {
        assert_eq!(name(None, Some("Jane.Doe@example.com"), &[]), "janedoe");
    }

    #[test]
    fn a_display_name_with_nothing_usable_falls_back_to_the_email() {
        assert_eq!(name(Some("李雷"), Some("lei@example.com"), &[]), "lei");
    }

    #[test]
    fn without_a_display_name_or_email_the_name_is_account() {
        assert_eq!(name(None, None, &[]), "account");
        assert_eq!(name(Some("!!"), Some("@example.com"), &[]), "account");
    }

    #[test]
    fn a_reserved_name_gets_a_number_as_a_taken_one_does() {
        assert_eq!(name(Some("List"), None, &[]), "list2");
        assert_eq!(name(None, Some("list@example.com"), &["list2"]), "list3");
    }

    #[test]
    fn a_taken_name_gets_the_next_free_number() {
        assert_eq!(name(Some("Work"), None, &["work"]), "work2");
        assert_eq!(name(Some("Work"), None, &["work", "work2", "work3"]), "work4");
    }
}
