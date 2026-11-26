//! SIP fax transmission and conservative delivery evidence.
pub mod archive;
pub mod datetime;
pub mod document;
pub mod media;
pub mod sip;
pub mod workflow;

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(output, "{byte:02x}").expect("writing to a string cannot fail");
    }
    output
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Confirmed,
    Partial,
    Unconfirmed,
    Failed,
}
/// Only a validated backend may supply confirmed_pages or final_confirmation.
/// A transport ACK is not a fax page confirmation.
pub fn outcome(
    expected: u32,
    confirmed_pages: Option<u32>,
    final_confirmation: bool,
    definitive_failure: bool,
) -> Outcome {
    if expected == 0
        || confirmed_pages.is_some_and(|n| n > expected)
        || (final_confirmation && definitive_failure)
    {
        return Outcome::Unconfirmed;
    }
    match confirmed_pages {
        Some(n) if n == expected && final_confirmation => Outcome::Confirmed,
        Some(n) if n > 0 && n < expected => Outcome::Partial,
        Some(0) if definitive_failure && !final_confirmation => Outcome::Failed,
        _ => Outcome::Unconfirmed,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evidence() {
        assert_eq!(outcome(5, Some(5), false, false), Outcome::Unconfirmed);
        assert_eq!(outcome(5, Some(5), true, false), Outcome::Confirmed);
        assert_eq!(outcome(5, Some(2), false, true), Outcome::Partial);
        assert_eq!(outcome(5, None, false, true), Outcome::Unconfirmed);
        assert_eq!(outcome(5, Some(0), false, true), Outcome::Failed);
        assert_eq!(outcome(5, Some(6), true, false), Outcome::Unconfirmed);
    }
}
