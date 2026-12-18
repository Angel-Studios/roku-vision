//! Allow-list rewriter for recorded XML bodies from ECP.

/// XML leaf elements whose text stays unchanged.
const ALLOWED_ELEMENTS: [&str; 16] = [
    "model-name",
    "model-number",
    "model-region",
    "is-tv",
    "is-stb",
    "software-version",
    "software-build",
    "ui-resolution",
    "power-mode",
    "developer-enabled",
    "supports-ecs-textedit",
    "supports-ecs-microphone",
    "supports-suspend",
    "supports-private-listening",
    "search-enabled",
    "voice-search-enabled",
];

/// Return true when `route` is `query/apps` or `query/active-app`.
pub(super) fn is_kept_ecp_route(route: &str) -> bool {
    route == "query/apps"
        || route.ends_with("/query/apps")
        || route == "query/active-app"
        || route.ends_with("/query/active-app")
}

/// Return true when a string body holds XML text.
pub(super) fn is_xml_body(content_type: Option<&str>, body: &str) -> bool {
    if content_type.is_some_and(|ct| ct.to_ascii_lowercase().contains("xml")) {
        return true;
    }
    body.trim_start().starts_with('<')
}

/// Rewrite an XML body with the section 9 allow list.
///
/// The text of each non-allowed element becomes `made-up`, and each attribute value
/// becomes `made-up`. Whitespace-only text and XML processing instructions stay as they
/// are.
pub(super) fn redact_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut stack: Vec<String> = Vec::new();
    let mut rest = input;

    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            emit_text(&mut out, rest, current_allowed(&stack));
            break;
        };

        if lt > 0 {
            emit_text(&mut out, &rest[..lt], current_allowed(&stack));
            rest = &rest[lt..];
        }

        if let Some(after) = rest.strip_prefix("<!--") {
            if let Some(end) = after.find("-->") {
                out.push_str("<!-- made-up -->");
                rest = &after[end + 3..];
            } else {
                out.push_str("<!-- made-up -->");
                break;
            }
        } else if let Some(after) = rest.strip_prefix("<![CDATA[") {
            if let Some(end) = after.find("]]>") {
                let data = &after[..end];
                if current_allowed(&stack) {
                    out.push_str("<![CDATA[");
                    out.push_str(data);
                    out.push_str("]]>");
                } else {
                    out.push_str("made-up");
                }
                rest = &after[end + 3..];
            } else {
                out.push_str("made-up");
                break;
            }
        } else if let Some(after) = rest.strip_prefix("<?") {
            if let Some(end) = after.find("?>") {
                out.push_str(&rest[..end + 4]);
                rest = &after[end + 2..];
            } else {
                out.push_str("made-up");
                break;
            }
        } else if rest.starts_with("<!") {
            if let Some(end) = rest.find('>') {
                out.push_str(&rest[..=end]);
                rest = &rest[end + 1..];
            } else {
                out.push_str("made-up");
                break;
            }
        } else if let Some(after) = rest.strip_prefix("</") {
            if let Some(end) = after.find('>') {
                let close_name = after[..end].trim();
                pop_element(&mut stack, close_name);
                out.push_str("</");
                out.push_str(close_name);
                out.push('>');
                rest = &after[end + 1..];
            } else {
                out.push_str("made-up");
                break;
            }
        } else {
            let Some(end) = find_tag_end(rest) else {
                out.push_str("made-up");
                break;
            };
            let tag_inner = &rest[1..end];
            let (rewritten, name, self_closing) = rewrite_start_tag(tag_inner);
            out.push('<');
            out.push_str(&rewritten);
            out.push('>');
            if !self_closing && !name.is_empty() {
                stack.push(name);
            }
            rest = &rest[end + 1..];
        }
    }

    out
}

fn current_allowed(stack: &[String]) -> bool {
    stack
        .last()
        .is_some_and(|name| ALLOWED_ELEMENTS.contains(&name.as_str()))
}

fn emit_text(out: &mut String, text: &str, allowed: bool) {
    if text.trim().is_empty() || allowed {
        out.push_str(text);
    } else {
        out.push_str("made-up");
    }
}

fn pop_element(stack: &mut Vec<String>, close_name: &str) {
    if let Some(pos) = stack.iter().rposition(|name| name == close_name) {
        stack.truncate(pos);
    }
}

/// Find the byte index of the `>` that ends a start tag, with quoted values skipped.
fn find_tag_end(tag: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (index, byte) in tag.bytes().enumerate() {
        match quote {
            Some(q) if byte == q => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Some(index),
            None => {}
        }
    }
    None
}

fn rewrite_start_tag(inner: &str) -> (String, String, bool) {
    let trimmed = inner.trim();
    let (body, self_closing) = trimmed
        .strip_suffix('/')
        .map_or((trimmed, false), |head| (head.trim_end(), true));

    let name_end = body
        .find(|c: char| c.is_ascii_whitespace())
        .unwrap_or(body.len());
    let name = &body[..name_end];
    let mut cursor = &body[name_end..];

    let mut out = String::from(name);
    while !cursor.is_empty() {
        let ws_end = cursor
            .find(|c: char| !c.is_ascii_whitespace())
            .unwrap_or(cursor.len());
        cursor = &cursor[ws_end..];
        if cursor.is_empty() {
            break;
        }

        let attr_end = cursor
            .find(|c: char| c == '=' || c.is_ascii_whitespace())
            .unwrap_or(cursor.len());
        let attr_name = &cursor[..attr_end];
        cursor = cursor[attr_end..].trim_start();

        if let Some(after_eq) = cursor.strip_prefix('=') {
            cursor = after_eq.trim_start();
            let quote = cursor.as_bytes().first().copied();
            if quote == Some(b'"') || quote == Some(b'\'') {
                let q = char::from(quote.unwrap_or(b'"'));
                let after_open = &cursor[1..];
                let val_end = after_open.find(q).unwrap_or(after_open.len());
                out.push(' ');
                out.push_str(attr_name);
                out.push('=');
                out.push(q);
                out.push_str("made-up");
                out.push(q);
                cursor = if val_end < after_open.len() {
                    &after_open[val_end + 1..]
                } else {
                    ""
                };
            } else {
                let val_end = cursor
                    .find(|c: char| c.is_ascii_whitespace())
                    .unwrap_or(cursor.len());
                out.push(' ');
                out.push_str(attr_name);
                out.push_str("=\"made-up\"");
                cursor = &cursor[val_end..];
            }
        } else if !attr_name.is_empty() {
            out.push(' ');
            out.push_str(attr_name);
        }
    }

    if self_closing {
        out.push_str(" /");
    }

    (out, name.to_owned(), self_closing)
}
