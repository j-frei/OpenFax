//! SIP Digest authentication from RFC 3261 §22 and RFCs 7616 and 8760.

use super::{invalid, random_hex, Response};
use md5::Md5;
use sha2::{Digest, Sha256, Sha512_256};
use std::collections::BTreeMap;
use std::io;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DigestAlgorithm {
    Md5,
    Sha256,
    Sha512_256,
}

impl DigestAlgorithm {
    pub fn name(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha256 => "SHA-256",
            Self::Sha512_256 => "SHA-512-256",
        }
    }

    fn hash(self, data: &str) -> String {
        match self {
            Self::Md5 => crate::hex(&Md5::digest(data)),
            Self::Sha256 => crate::hex(&Sha256::digest(data)),
            Self::Sha512_256 => crate::hex(&Sha512_256::digest(data)),
        }
    }
}

pub(super) struct Challenge {
    pub algorithm: DigestAlgorithm,
    proxy: bool,
    realm: String,
    nonce: String,
    opaque: Option<String>,
    qop: bool,
    count: u32,
}

impl Challenge {
    pub fn from_response(response: &Response) -> io::Result<Self> {
        let proxy = response.status == 407;
        let name = if proxy {
            "Proxy-Authenticate"
        } else {
            "WWW-Authenticate"
        };
        response
            .values(name)
            .filter_map(|value| Self::parse(value, proxy))
            .max_by_key(|challenge| challenge.algorithm)
            .ok_or_else(|| invalid("registrar did not offer a supported Digest challenge"))
    }

    fn parse(value: &str, proxy: bool) -> Option<Self> {
        let (scheme, parameters) = value.split_once(char::is_whitespace)?;
        if !scheme.eq_ignore_ascii_case("Digest") {
            return None;
        }
        let mut fields = parse_parameters(parameters)?;
        let algorithm = match fields
            .remove("algorithm")
            .as_deref()
            .unwrap_or("MD5")
            .to_ascii_uppercase()
            .as_str()
        {
            "MD5" => DigestAlgorithm::Md5,
            "SHA-256" => DigestAlgorithm::Sha256,
            "SHA-512-256" => DigestAlgorithm::Sha512_256,
            _ => return None,
        };
        let qop = match fields.get("qop") {
            Some(modes)
                if modes
                    .split(',')
                    .any(|mode| mode.trim().eq_ignore_ascii_case("auth")) =>
            {
                true
            }
            Some(_) => return None,
            None => false,
        };
        let realm = fields.remove("realm")?;
        let nonce = fields.remove("nonce").filter(|nonce| !nonce.is_empty())?;
        Some(Self {
            algorithm,
            proxy,
            realm,
            nonce,
            opaque: fields.remove("opaque"),
            qop,
            count: 0,
        })
    }

    pub fn header(
        &mut self,
        username: &str,
        password: &str,
        method: &str,
        uri: &str,
    ) -> io::Result<String> {
        self.count = self
            .count
            .checked_add(1)
            .ok_or_else(|| invalid("Digest nonce count exhausted"))?;
        let cnonce = if self.qop {
            random_hex::<16>()?
        } else {
            String::new()
        };
        Ok(self.build_header(username, password, method, uri, &cnonce))
    }

    fn build_header(
        &self,
        username: &str,
        password: &str,
        method: &str,
        uri: &str,
        cnonce: &str,
    ) -> String {
        let ha1 = self
            .algorithm
            .hash(&format!("{username}:{}:{password}", self.realm));
        let ha2 = self.algorithm.hash(&format!("{method}:{uri}"));
        let nc = format!("{:08x}", self.count);
        let response = if self.qop {
            self.algorithm
                .hash(&format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", self.nonce))
        } else {
            self.algorithm.hash(&format!("{ha1}:{}:{ha2}", self.nonce))
        };
        let header = if self.proxy {
            "Proxy-Authorization"
        } else {
            "Authorization"
        };
        let mut value =
            format!(
            "{header}: Digest username={}, realm={}, nonce={}, uri={}, algorithm={}, response={}",
            quoted(username), quoted(&self.realm), quoted(&self.nonce), quoted(uri),
            self.algorithm.name(), quoted(&response),
        );
        if self.qop {
            value.push_str(&format!(", qop=auth, nc={nc}, cnonce={}", quoted(cnonce)));
        }
        if let Some(opaque) = &self.opaque {
            value.push_str(&format!(", opaque={}", quoted(opaque)));
        }
        value
    }
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn parse_parameters(mut input: &str) -> Option<BTreeMap<String, String>> {
    let mut parameters = BTreeMap::new();
    loop {
        let (key, remainder) = input.split_once('=')?;
        let key = key.trim().to_ascii_lowercase();
        if key.is_empty()
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            return None;
        }
        let remainder = remainder.trim_start();
        let (value, next) = if let Some(body) = remainder.strip_prefix('"') {
            parse_quoted(body)?
        } else {
            let end = remainder.find(',').unwrap_or(remainder.len());
            (remainder[..end].trim().to_owned(), &remainder[end..])
        };
        if parameters.insert(key, value).is_some() {
            return None;
        }
        input = next.trim_start();
        if input.is_empty() {
            return Some(parameters);
        }
        input = input.strip_prefix(',')?;
    }
}

fn parse_quoted(input: &str) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut chars = input.char_indices();
    while let Some((offset, c)) = chars.next() {
        match c {
            '"' => return Some((value, &input[offset + 1..])),
            '\\' => value.push(chars.next()?.1),
            _ => value.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_rfc_digest_shape_with_quoted_values() {
        let mut challenge = Challenge::parse(
            r#"Digest realm="fritz, box", nonce="abc", qop="auth-int, auth", opaque="x\"y""#,
            false,
        )
        .unwrap();
        challenge.count = 1;
        let header = challenge.build_header(
            "user",
            "test-password",
            "REGISTER",
            "sip:192.0.2.1",
            "c0ffee",
        );
        assert!(
            header.contains(r#"response="01d8c58bf2981787d013e3b88b63676a""#),
            "{header}"
        );
        assert!(header.contains(r#"opaque="x\"y""#));
        assert!(header.contains("qop=auth, nc=00000001"));
    }

    #[test]
    fn selects_the_strongest_usable_challenge() {
        let response = Response::parse(b"SIP/2.0 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"a\", nonce=\"b\", algorithm=MD5\r\nWWW-Authenticate: Digest realm=\"a\", nonce=\"b\", algorithm=SHA-256, qop=\"auth\"\r\nWWW-Authenticate: Digest realm=\"a\", nonce=\"b\", algorithm=SHA-512-256, qop=\"auth-int\"\r\n\r\n").unwrap();
        assert_eq!(
            Challenge::from_response(&response).unwrap().algorithm,
            DigestAlgorithm::Sha256
        );
    }
}
