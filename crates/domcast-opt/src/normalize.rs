//! The one normalised view of a recorded string that `patch` text rules and `verify_no_pii`
//! both match against, so what verification checks is exactly what redaction can see.
//!
//! A string's views are: the raw string; HTML character references decoded; percent-encoding
//! decoded (repeatedly, for double encoding), also with `+` read as a space (form encoding);
//! and, for anything URL-shaped, each path segment, query key and value, and fragment decoded on
//! its own. A rule matches a string if it matches any view.

/// All views of `s` (the raw string first), without duplicates.
pub fn views(s: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![s.to_string()];
    let push = |out: &mut Vec<String>, v: String| {
        if !v.is_empty() && !out.contains(&v) {
            out.push(v);
        }
    };
    if !s.contains(['&', '%', '+']) {
        return out;
    }
    let entities = decode_entities(s);
    push(&mut out, entities.clone());
    for base in [s.to_string(), entities] {
        let mut cur = base;
        for _ in 0..3 {
            let next = percent_decode(&cur, false);
            if next == cur {
                break;
            }
            cur = next;
            push(&mut out, cur.clone());
        }
        push(&mut out, percent_decode(&cur, true));
        if cur.contains(['?', '#', '=', '/']) {
            for part in cur.split(['?', '&', '#', '=', '/', ';']) {
                push(&mut out, percent_decode(part, true));
            }
        }
    }
    out
}

fn percent_decode(s: &str, plus_is_space: bool) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                match (hex(b[i + 1]), hex(b[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push(h * 16 + l);
                        i += 3;
                    }
                    _ => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail[1..].find(';').map(|e| e + 1).filter(|&e| e <= 12);
        let decoded = end.and_then(|e| {
            let name = &tail[1..e];
            let ch = if let Some(num) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                u32::from_str_radix(num, 16).ok().and_then(char::from_u32)
            } else if let Some(num) = name.strip_prefix('#') {
                num.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                match name {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some('\u{a0}'),
                    "commat" => Some('@'),
                    "period" => Some('.'),
                    "plus" => Some('+'),
                    _ => None,
                }
            };
            ch.map(|c| (c, e + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &tail[len..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::views;

    #[test]
    fn decodes_percent_entities_plus_and_url_parts() {
        let v = views("/login?prefill_email=jane.doe%40example.com&name=Jane+Doe#x");
        assert!(v.iter().any(|s| s.contains("jane.doe@example.com")));
        assert!(v.iter().any(|s| s == "Jane Doe"));
        assert!(views("jane&#46;doe&#x40;example&period;com").iter().any(|s| s == "jane.doe@example.com"));
        assert!(views("a%2540b.io").iter().any(|s| s == "a@b.io"), "double encoding");
        assert_eq!(views("plain text"), ["plain text"]);
        assert!(views("100%").contains(&"100%".to_string()));
    }
}
