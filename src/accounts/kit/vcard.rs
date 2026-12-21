//! vCard (RFC 6350 / 2426) parsing for the properties a launcher searches.

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Contact {
    pub uid: String,
    pub name: String,
    pub nickname: String,
    /// The preferred address first, then in file order.
    pub emails: Vec<String>,
    /// The preferred number first, then in file order.
    pub phones: Vec<String>,
    pub org: String,
}

/// Removes the line folds: a line starting with a space or tab continues the
/// previous one.
pub fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = raw.strip_prefix([' ', '\t'])
            && let Some(last) = lines.last_mut()
        {
            last.push_str(rest);
            continue;
        }
        lines.push(raw.to_string());
    }
    lines
}

/// Name, parameters and raw value of one content line.
pub type SplitLine<'a> = (String, Vec<(String, String)>, &'a str);

/// Splits `NAME;PARAM=V;PARAM=V:VALUE` at the first colon outside quotes.
/// Returns the upper-cased name without any group prefix, the upper-cased
/// parameters as (name, value), and the raw value.
pub fn split_line(line: &str) -> Option<SplitLine<'_>> {
    let mut quoted = false;
    let mut colon = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut parts = split_unquoted(head, ';').into_iter();
    let name = parts.next()?;
    let name = name.rsplit('.').next().unwrap_or(&name).to_uppercase();
    let params = parts
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (k.to_uppercase(), v.trim_matches('"').to_string()),
            // vCard 2.1 bare type: `TEL;WORK:`.
            None => ("TYPE".to_string(), p.to_uppercase()),
        })
        .collect();
    Some((name, params, value))
}

fn split_unquoted(text: &str, sep: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in text.chars() {
        if c == '"' {
            quoted = !quoted;
        }
        if c == sep && !quoted {
            out.push(String::new());
        } else {
            out.last_mut().unwrap().push(c);
        }
    }
    out
}

/// Splits a structured value (N, ORG) at unescaped `;`, unescaping each part.
fn structured(value: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut escaped = false;
    for c in value.chars() {
        if escaped {
            out.last_mut().unwrap().push(match c {
                'n' | 'N' => '\n',
                other => other,
            });
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == ';' {
            out.push(String::new());
        } else {
            out.last_mut().unwrap().push(c);
        }
    }
    out
}

/// Unescapes a text value: `\n`, `\,`, `\;`, `\\`.
pub fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn is_preferred(params: &[(String, String)]) -> bool {
    params.iter().any(|(k, v)| {
        (k == "TYPE" && v.to_uppercase().split(',').any(|t| t == "PREF")) || k == "PREF"
    })
}

/// Parses one vCard. None without a UID-less, name-less shell: a card needs
/// some name, nickname, organization or address to be worth listing.
pub fn parse(text: &str) -> Option<Contact> {
    let mut c = Contact::default();
    let mut fn_name = String::new();
    let mut n_name = String::new();
    let mut pref_email = None;
    let mut pref_phone = None;
    let mut in_card = false;
    for line in unfold(text) {
        let Some((name, params, value)) = split_line(&line) else {
            continue;
        };
        match name.as_str() {
            "BEGIN" if value.eq_ignore_ascii_case("VCARD") => in_card = true,
            "END" if value.eq_ignore_ascii_case("VCARD") => break,
            _ if !in_card => {}
            "UID" => c.uid = unescape(value),
            "FN" => fn_name = unescape(value).trim().to_string(),
            "N" => {
                let p = structured(value);
                let part = |i: usize| p.get(i).map(|s| s.trim()).unwrap_or("");
                // family;given;additional;prefix;suffix
                n_name = [part(1), part(2), part(0)]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            "NICKNAME" => c.nickname = unescape(value).trim().to_string(),
            "ORG" => {
                c.org = structured(value)
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
            "EMAIL" => {
                let v = unescape(value).trim().to_string();
                if !v.is_empty() {
                    if is_preferred(&params) && pref_email.is_none() {
                        pref_email = Some(c.emails.len());
                    }
                    c.emails.push(v);
                }
            }
            "TEL" => {
                let v = unescape(value)
                    .trim()
                    .trim_start_matches("tel:")
                    .to_string();
                if !v.is_empty() {
                    if is_preferred(&params) && pref_phone.is_none() {
                        pref_phone = Some(c.phones.len());
                    }
                    c.phones.push(v);
                }
            }
            _ => {}
        }
    }
    if let Some(i) = pref_email.filter(|&i| i > 0) {
        let e = c.emails.remove(i);
        c.emails.insert(0, e);
    }
    if let Some(i) = pref_phone.filter(|&i| i > 0) {
        let p = c.phones.remove(i);
        c.phones.insert(0, p);
    }
    c.name = if !fn_name.is_empty() {
        fn_name
    } else if !n_name.is_empty() {
        n_name
    } else if !c.nickname.is_empty() {
        c.nickname.clone()
    } else if !c.org.is_empty() {
        c.org.clone()
    } else {
        c.emails.first().cloned().unwrap_or_default()
    };
    if c.name.is_empty() {
        return None;
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_lines_join_without_the_fold_character() {
        let card = "BEGIN:VCARD\r\nFN:Alexandria Montgom\r\n ery-Smith\r\nUID:u1\r\nEND:VCARD\r\n";
        assert_eq!(parse(card).unwrap().name, "Alexandria Montgomery-Smith");
    }

    #[test]
    fn escaped_commas_semicolons_and_backslashes_are_text() {
        let card = "BEGIN:VCARD\nFN:Smith\\, Jo\\; Esq\\\\\nORG:Acme\\, Inc.;R\\&D;\nEND:VCARD";
        let c = parse(card).unwrap();
        assert_eq!(c.name, "Smith, Jo; Esq\\");
        assert_eq!(c.org, "Acme, Inc., R&D");
    }

    #[test]
    fn several_emails_and_phones_keep_order_with_the_preferred_first() {
        let card = "BEGIN:VCARD\nFN:Ann\nEMAIL;TYPE=WORK:work@x.org\nEMAIL;TYPE=HOME,PREF:home@x.org\n\
                    TEL;TYPE=CELL:+1 555 0100\nTEL;TYPE=WORK:555 0101\nEND:VCARD";
        let c = parse(card).unwrap();
        assert_eq!(c.emails, ["home@x.org", "work@x.org"]);
        assert_eq!(c.phones, ["+1 555 0100", "555 0101"]);
    }

    #[test]
    fn without_a_preference_the_first_email_leads() {
        let card = "BEGIN:VCARD\nFN:Ann\nEMAIL:a@x.org\nEMAIL:b@x.org\nEND:VCARD";
        assert_eq!(parse(card).unwrap().emails, ["a@x.org", "b@x.org"]);
    }

    #[test]
    fn utf8_names_and_groups_parse() {
        let card = "BEGIN:VCARD\nitem1.EMAIL;type=INTERNET:jose@exemplo.br\nFN:José Müller 李雷\nNICKNAME:Zé\nEND:VCARD";
        let c = parse(card).unwrap();
        assert_eq!(c.name, "José Müller 李雷");
        assert_eq!(c.nickname, "Zé");
        assert_eq!(c.emails, ["jose@exemplo.br"]);
    }

    #[test]
    fn a_missing_fn_falls_back_to_the_structured_name() {
        let card = "BEGIN:VCARD\nN:Lovelace;Ada;King;Countess;\nEND:VCARD";
        assert_eq!(parse(card).unwrap().name, "Ada King Lovelace");
    }

    #[test]
    fn a_card_without_any_name_falls_back_to_org_then_email_then_none() {
        assert_eq!(
            parse("BEGIN:VCARD\nORG:Acme;Sales\nEND:VCARD")
                .unwrap()
                .name,
            "Acme, Sales"
        );
        assert_eq!(
            parse("BEGIN:VCARD\nEMAIL:x@y.org\nEND:VCARD").unwrap().name,
            "x@y.org"
        );
        assert!(parse("BEGIN:VCARD\nUID:1\nEND:VCARD").is_none());
    }

    #[test]
    fn a_quoted_parameter_may_contain_a_colon() {
        let card = "BEGIN:VCARD\nFN:Q\nEMAIL;X-LABEL=\"a:b\";TYPE=PREF:q@x.org\nEND:VCARD";
        assert_eq!(parse(card).unwrap().emails, ["q@x.org"]);
    }
}
