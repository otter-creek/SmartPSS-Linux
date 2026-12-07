//! HTTP and RTSP Digest authentication challenge parsing and response building.

use crate::md5::md5_hex;
use rand::Rng;

/// Parsed `WWW-Authenticate: Digest ...` challenge parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestChallenge {
    pub realm: String,
    pub nonce: String,
    pub qop: Option<String>,
    pub opaque: Option<String>,
    pub algorithm: Option<String>,
    pub stale: bool,
}

/// Parse a `WWW-Authenticate` header containing a `Digest` challenge.
pub fn parse_www_authenticate(header: &str) -> Option<DigestChallenge> {
    let trimmed = header.trim();
    let prefix = trimmed.get(..6)?;
    if !prefix.eq_ignore_ascii_case("digest") {
        return None;
    }
    let rest = trimmed.get(6..)?.trim_start();
    if rest.is_empty() && trimmed.len() > 6 {
        return None;
    }

    let mut realm = None;
    let mut nonce = None;
    let mut qop_raw = None;
    let mut opaque = None;
    let mut algorithm = None;
    let mut stale = false;

    for (k, v) in split_digest_params(rest) {
        match k.to_ascii_lowercase().as_str() {
            "realm" => realm = Some(v),
            "nonce" => nonce = Some(v),
            "qop" => qop_raw = Some(v),
            "opaque" => opaque = Some(v),
            "algorithm" => algorithm = Some(v),
            "stale" => stale = v.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    let qop = qop_raw.and_then(|raw| {
        let tokens: Vec<&str> = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if tokens.iter().any(|t| t.eq_ignore_ascii_case("auth")) {
            Some("auth".to_string())
        } else {
            tokens.first().map(|t| (*t).to_string())
        }
    });

    Some(DigestChallenge {
        realm: realm?,
        nonce: nonce?,
        qop,
        opaque,
        algorithm,
        stale,
    })
}

fn split_digest_params(input: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        let key = input[key_start..i].trim().to_string();
        if i >= bytes.len() || bytes[i] != b'=' {
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            continue;
        }
        i += 1; // skip '='

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }

        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1; // skip opening quote
            let mut buf = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    buf.push(bytes[i + 1] as char);
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    buf.push(bytes[i] as char);
                    i += 1;
                }
            }
            buf
        } else {
            let val_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            input[val_start..i].trim().to_string()
        };

        if !key.is_empty() {
            out.push((key, val));
        }
    }

    out
}

/// Build a `Digest ...` value for an HTTP or RTSP `Authorization` header.
///
/// Supports both `qop="auth"` (HTTP CGI on Dahua NVRs) and omitted `qop`
/// (RTSP on Dahua NVRs).
pub fn build_authorization(
    challenge: &DigestChallenge,
    username: &str,
    password: &str,
    method: &str,
    uri: &str,
    nc: u32,
    cnonce: &str,
) -> String {
    let mut ha1 = md5_hex(format!("{username}:{}:{password}", challenge.realm).as_bytes());
    if let Some(alg) = &challenge.algorithm {
        if alg.eq_ignore_ascii_case("md5-sess") {
            ha1 = md5_hex(format!("{ha1}:{}:{cnonce}", challenge.nonce).as_bytes());
        }
    }

    let ha2 = md5_hex(format!("{method}:{uri}").as_bytes());
    let nc_hex = format!("{nc:08x}");

    let response = if let Some(qop) = &challenge.qop {
        md5_hex(format!("{ha1}:{}:{nc_hex}:{cnonce}:{qop}:{ha2}", challenge.nonce).as_bytes())
    } else {
        md5_hex(format!("{ha1}:{}:{ha2}", challenge.nonce).as_bytes())
    };

    let mut header = format!(
        "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\"",
        escape_quoted(username),
        escape_quoted(&challenge.realm),
        escape_quoted(&challenge.nonce),
        escape_quoted(uri),
    );

    if let Some(alg) = &challenge.algorithm {
        header.push_str(&format!(", algorithm={alg}"));
    }

    if let Some(qop) = &challenge.qop {
        header.push_str(&format!(
            ", qop={qop}, nc={nc_hex}, cnonce=\"{}\"",
            escape_quoted(cnonce)
        ));
    }

    header.push_str(&format!(", response=\"{response}\""));

    if let Some(opaque) = &challenge.opaque {
        header.push_str(&format!(", opaque=\"{}\"", escape_quoted(opaque)));
    }

    header
}

fn escape_quoted(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Generate a random 16-hex-character `cnonce`.
pub fn random_cnonce() -> String {
    let v: u64 = rand::rng().random();
    format!("{v:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dahua_http_challenge_with_empty_opaque() {
        let hdr = r#"Digest realm="Login to 0123456789abcdef0123456789abcdef", qop="auth", nonce="1122334455", opaque="""#;
        let ch = parse_www_authenticate(hdr).expect("challenge parses");
        assert_eq!(ch.realm, "Login to 0123456789abcdef0123456789abcdef");
        assert_eq!(ch.nonce, "1122334455");
        assert_eq!(ch.qop.as_deref(), Some("auth"));
        assert_eq!(ch.opaque.as_deref(), Some(""));
        assert!(!ch.stale);
    }

    #[test]
    fn parse_dahua_rtsp_challenge_without_qop() {
        let hdr = r#"Digest realm="Login to 0123456789abcdef0123456789abcdef", nonce="deadbeef0123456789abcdef01234567""#;
        let ch = parse_www_authenticate(hdr).expect("rtsp challenge parses");
        assert_eq!(ch.realm, "Login to 0123456789abcdef0123456789abcdef");
        assert_eq!(ch.nonce, "deadbeef0123456789abcdef01234567");
        assert_eq!(ch.qop, None);
        assert_eq!(ch.opaque, None);
    }

    #[test]
    fn parse_comma_separated_qop_prefers_auth() {
        let hdr = r#"digest realm="test", nonce="1234", qop="auth-int, auth", stale=true"#;
        let ch = parse_www_authenticate(hdr).unwrap();
        assert_eq!(ch.qop.as_deref(), Some("auth"));
        assert!(ch.stale);
    }

    #[test]
    fn build_http_and_rtsp_authorization_headers() {
        let http_ch = DigestChallenge {
            realm: "Login to dev".into(),
            nonce: "112233".into(),
            qop: Some("auth".into()),
            opaque: Some(String::new()),
            algorithm: None,
            stale: false,
        };
        let auth_http = build_authorization(
            &http_ch,
            "admin",
            "secret",
            "GET",
            "/cgi-bin/magicBox.cgi?action=getSystemInfo",
            1,
            "abcdef0123456789",
        );
        let ha1 = md5_hex(b"admin:Login to dev:secret");
        let ha2 = md5_hex(b"GET:/cgi-bin/magicBox.cgi?action=getSystemInfo");
        let expected_resp =
            md5_hex(format!("{ha1}:112233:00000001:abcdef0123456789:auth:{ha2}").as_bytes());
        assert!(auth_http.contains("qop=auth, nc=00000001, cnonce=\"abcdef0123456789\""));
        assert!(auth_http.contains(&format!("response=\"{expected_resp}\"")));
        assert!(auth_http.contains("opaque=\"\""));

        let rtsp_ch = DigestChallenge {
            realm: "Login to dev".into(),
            nonce: "aabbcc".into(),
            qop: None,
            opaque: None,
            algorithm: None,
            stale: false,
        };
        let auth_rtsp = build_authorization(
            &rtsp_ch,
            "admin",
            "secret",
            "DESCRIBE",
            "rtsp://192.168.1.100:554/cam/realmonitor?channel=1&subtype=0",
            1,
            "ignored",
        );
        let ha2_rtsp =
            md5_hex(b"DESCRIBE:rtsp://192.168.1.100:554/cam/realmonitor?channel=1&subtype=0");
        let expected_rtsp = md5_hex(format!("{ha1}:aabbcc:{ha2_rtsp}").as_bytes());
        assert!(!auth_rtsp.contains("qop="));
        assert!(!auth_rtsp.contains("nc="));
        assert!(!auth_rtsp.contains("cnonce="));
        assert!(auth_rtsp.contains(&format!("response=\"{expected_rtsp}\"")));
    }
}
