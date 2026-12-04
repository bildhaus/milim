//! PII detectors: email, phone, SSN, payment card, and IP address.
//!
//! Each candidate a regex finds is validated in code, so ordinary coding
//! content (version numbers, timestamps, hashes, UUIDs, floats, package
//! specifiers) is not mistaken for PII.

use std::sync::OnceLock;

use regex::Regex;

use crate::{Detection, DetectionKind};

struct PiiRule {
    kind: DetectionKind,
    regex: Regex,
    accepts: fn(&str, usize, usize) -> bool,
}

fn pii_rules() -> &'static [PiiRule] {
    static RULES: OnceLock<Vec<PiiRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            PiiRule {
                kind: DetectionKind::Email,
                regex: Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").unwrap(),
                accepts: email_accepts,
            },
            PiiRule {
                kind: DetectionKind::Ssn,
                regex: Regex::new(r"\d{3}-\d{2}-\d{4}").unwrap(),
                accepts: ssn_accepts,
            },
            PiiRule {
                kind: DetectionKind::CreditCard,
                regex: Regex::new(
                    r"\d{4}[ -]\d{4}[ -]\d{4}[ -]\d{4}|\d{4}[ -]\d{6}[ -]\d{5}|\d{13,19}",
                )
                .unwrap(),
                accepts: card_accepts,
            },
            PiiRule {
                kind: DetectionKind::Phone,
                // A phone number needs its formatting to count: a `+` country
                // code, a parenthesized area code, or dash/dot separated
                // groups. A bare run of digits is far more often an id or a
                // timestamp.
                regex: Regex::new(concat!(
                    r"\+\d{1,3}[-. ]?\(?\d{1,4}\)?(?:[-. ]?\d{1,4}){1,4}",
                    r"|(?:1[-. ])?\(\d{3}\) ?\d{3}[-. ]\d{4}",
                    r"|(?:1[-.])?\d{3}-\d{3}-\d{4}",
                    r"|(?:1[-.])?\d{3}\.\d{3}\.\d{4}",
                ))
                .unwrap(),
                accepts: phone_accepts,
            },
            PiiRule {
                kind: DetectionKind::IpAddress,
                regex: Regex::new(r"(?:\d{1,3}\.){3}\d{1,3}").unwrap(),
                accepts: ip_accepts,
            },
        ]
    })
}

/// Every PII match in `text`, unmerged and in rule order.
pub(crate) fn detect(text: &str) -> Vec<Detection> {
    let mut detections = Vec::new();
    for rule in pii_rules() {
        for found in rule.regex.find_iter(text) {
            if (rule.accepts)(text, found.start(), found.end()) {
                detections.push(Detection {
                    kind: rule.kind,
                    value: found.as_str().to_string(),
                    start: found.start(),
                    end: found.end(),
                });
            }
        }
    }
    detections
}

/// Whether the number at `start..end` stands alone rather than continuing a
/// longer identifier, digit run, dotted number, or dashed id.
fn stands_alone(text: &str, start: usize, end: usize) -> bool {
    let before = &text.as_bytes()[..start];
    let after = &text.as_bytes()[end..];
    let joined_before = match before {
        [.., last] if last.is_ascii_alphanumeric() || *last == b'_' => true,
        [.., previous, b'.'] => previous.is_ascii_digit(),
        [.., previous, b'-'] => previous.is_ascii_alphanumeric(),
        _ => false,
    };
    let joined_after = match after {
        [first, ..] if first.is_ascii_alphanumeric() || *first == b'_' => true,
        [b'.', next, ..] => next.is_ascii_digit(),
        [b'-', next, ..] => next.is_ascii_alphanumeric(),
        _ => false,
    };
    !joined_before && !joined_after
}

fn digits(value: &str) -> Vec<u8> {
    value
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|byte| byte - b'0')
        .collect()
}

fn email_accepts(text: &str, start: usize, end: usize) -> bool {
    let Some((local, domain)) = text[start..end].split_once('@') else {
        return false;
    };
    // An scp-style Git remote (`git@github.com:org/repo.git`) names a host,
    // not a mailbox.
    if local == "git" && text[end..].starts_with(':') {
        return false;
    }
    // A package or asset specifier: `react@18.2.0-next.abc`, `icon@2x.png`.
    let mut labels = domain.split('.');
    let first = labels.next().unwrap_or_default();
    let retina = first.len() == 2 && first.ends_with('x') && first.as_bytes()[0].is_ascii_digit();
    let numeric_label = labels.any(|label| label.bytes().all(|byte| byte.is_ascii_digit()));
    !retina && !numeric_label
}

fn ssn_accepts(text: &str, start: usize, end: usize) -> bool {
    let value = &text[start..end];
    stands_alone(text, start, end)
        && !matches!(&value[..3], "000" | "666")
        && &value[4..6] != "00"
        && &value[7..] != "0000"
}

fn luhn_valid(digits: &[u8]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(index, digit)| {
            let digit = u32::from(*digit);
            if index % 2 == 1 {
                let doubled = digit * 2;
                if doubled > 9 {
                    doubled - 9
                } else {
                    doubled
                }
            } else {
                digit
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// Whether the leading digits and length match a card network's numbering.
fn card_network(digits: &[u8]) -> bool {
    let prefix = |length: usize| {
        digits[..length]
            .iter()
            .fold(0u32, |value, digit| value * 10 + u32::from(*digit))
    };
    let length = digits.len();
    match digits[0] {
        // Visa
        4 => matches!(length, 13 | 16 | 19),
        // Mastercard
        5 => (51..=55).contains(&prefix(2)) && length == 16,
        2 => (2221..=2720).contains(&prefix(4)) && length == 16,
        3 => {
            // American Express, Diners Club, JCB
            (matches!(prefix(2), 34 | 37) && length == 15)
                || ((matches!(prefix(2), 36 | 38 | 39) || (300..=305).contains(&prefix(3)))
                    && length == 14)
                || ((3528..=3589).contains(&prefix(4)) && (16..=19).contains(&length))
        }
        // Discover, UnionPay
        6 => {
            (prefix(4) == 6011
                || prefix(2) == 65
                || prefix(2) == 62
                || (644..=649).contains(&prefix(3)))
                && (16..=19).contains(&length)
        }
        _ => false,
    }
}

fn card_accepts(text: &str, start: usize, end: usize) -> bool {
    let digits = digits(&text[start..end]);
    stands_alone(text, start, end) && card_network(&digits) && luhn_valid(&digits)
}

fn phone_accepts(text: &str, start: usize, end: usize) -> bool {
    let value = &text[start..end];
    let count = digits(value).len();
    if value.starts_with('+') {
        // `x+15551234567` is arithmetic, not a dialled number.
        let attached = text.as_bytes()[..start]
            .last()
            .is_some_and(|last| last.is_ascii_alphanumeric() || matches!(last, b'_' | b')' | b']'));
        return !attached
            && (9..=15).contains(&count)
            && stands_alone(text, start + 1, end)
            && value.matches('(').count() == value.matches(')').count();
    }
    stands_alone(text, start, end)
}

fn ip_accepts(text: &str, start: usize, end: usize) -> bool {
    let value = &text[start..end];
    let mut octets = [0u16; 4];
    for (index, part) in value.split('.').enumerate() {
        // `01.02.03.04` is not how an address is written.
        if part.len() > 1 && part.starts_with('0') {
            return false;
        }
        match part.parse::<u16>() {
            Ok(octet) if octet <= 255 => octets[index] = octet,
            _ => return false,
        }
    }
    // Unspecified, loopback, multicast, and netmask-style values identify
    // nobody.
    if matches!(octets[0], 0 | 127) || octets[0] >= 224 {
        return false;
    }
    let before = &text.as_bytes()[..start];
    let after = &text.as_bytes()[end..];
    let joined = match before {
        [.., last] if last.is_ascii_alphanumeric() || matches!(last, b'_' | b'.') => true,
        // A pinned dependency: `^1.2.3.4`, `~1.2.3.4`, `==1.2.3.4`, `>=1.2.3.4`.
        [.., b'^' | b'~'] | [.., b'=' | b'>' | b'<', b'='] => true,
        _ => false,
    } || match after {
        [first, ..] if first.is_ascii_alphanumeric() || *first == b'_' => true,
        [b'.', next, ..] => next.is_ascii_digit(),
        // A pre-release suffix: `1.2.3.4-beta`.
        [b'-' | b'+', next, ..] => next.is_ascii_alphabetic(),
        _ => false,
    };
    !joined && !version_label_precedes(text, start)
}

/// Whether the text just before `start`, on the same line, labels the number
/// as a version (`"version": "1.2.3.4"`, `Version 10.0.19041.1`).
fn version_label_precedes(text: &str, start: usize) -> bool {
    let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
    let mut window_start = start.saturating_sub(24).max(line_start);
    while !text.is_char_boundary(window_start) {
        window_start += 1;
    }
    text[window_start..start]
        .to_ascii_lowercase()
        .contains("version")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<DetectionKind> {
        detect(text)
            .into_iter()
            .map(|detection| detection.kind)
            .collect()
    }

    #[test]
    fn luhn_and_network_gate_card_numbers() {
        assert_eq!(
            kinds("card 4111 1111 1111 1111"),
            [DetectionKind::CreditCard]
        );
        assert_eq!(kinds("amex 3782-822463-10005"), [DetectionKind::CreditCard]);
        assert_eq!(kinds("5555555555554444"), [DetectionKind::CreditCard]);
        // Fails the checksum, has no network prefix, or is part of a longer number.
        assert!(kinds("4111 1111 1111 1112").is_empty());
        assert!(kinds("1700000000000000").is_empty());
        assert!(kinds("0.4111111111111111").is_empty());
        assert!(kinds("id-4111111111111111-x").is_empty());
    }

    #[test]
    fn ip_addresses_need_valid_octets_and_no_version_context() {
        assert_eq!(kinds("host 203.0.113.7:8080"), [DetectionKind::IpAddress]);
        assert_eq!(kinds("192.168.1.20"), [DetectionKind::IpAddress]);
        assert_eq!(kinds("allow 10.1.2.3/24"), [DetectionKind::IpAddress]);
        for clean in [
            "127.0.0.1:7377",
            "0.0.0.0",
            "255.255.255.0",
            "Chrome/120.0.6099.71",
            "\"version\": \"1.2.3.4\"",
            "AssemblyVersion(\"1.0.0.0\")",
            "pkg==1.2.3.4",
            "v1.2.3.4",
            "1.2.3.4.5",
            "1.2.3.4-beta",
            "01.02.03.04",
        ] {
            assert!(kinds(clean).is_empty(), "{clean}");
        }
    }

    #[test]
    fn phone_numbers_need_their_formatting() {
        for phone in [
            "call 555-123-4567",
            "(555) 123-4567",
            "1-555-123-4567",
            "555.123.4567",
            "+1 555 123 4567",
            "+15551234567",
            "+44 20 7946 0958",
            "+972-52-123-4567",
        ] {
            assert_eq!(kinds(phone), [DetectionKind::Phone], "{phone}");
        }
        for clean in [
            "1700000000",
            "5551234567",
            "17000000000",
            "100 200 3000",
            "abc-555-123-4567",
            "555-123-4567-9",
            "x+15551234567",
        ] {
            assert!(kinds(clean).is_empty(), "{clean}");
        }
    }

    #[test]
    fn ssn_rejects_unissued_ranges_and_longer_ids() {
        assert_eq!(kinds("SSN 123-45-6789"), [DetectionKind::Ssn]);
        for clean in [
            "000-45-6789",
            "123-00-6789",
            "123-45-0000",
            "9123-45-6789",
            "123-45-6789-1",
        ] {
            assert!(kinds(clean).is_empty(), "{clean}");
        }
    }

    #[test]
    fn emails_exclude_remotes_and_package_specifiers() {
        assert_eq!(kinds("mail a@b.com"), [DetectionKind::Email]);
        assert_eq!(kinds("user@163.com"), [DetectionKind::Email]);
        for clean in [
            "git@github.com:org/repo.git",
            "react@18.2.0-next.abc",
            "icon@2x.png",
        ] {
            assert!(kinds(clean).is_empty(), "{clean}");
        }
    }
}
