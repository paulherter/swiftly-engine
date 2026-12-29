//! The XML form of an answer, made from the same JSON value the `f=json` form sends. The rule
//! (the one the OpenSubsonic documents use for both forms): a scalar member becomes an attribute,
//! an object member a child element, an array member one child element per entry; a member named
//! `value` is the text of its element.

use serde_json::Value;

fn esc(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Characters XML 1.0 can not carry.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn element(name: &str, v: &Value, out: &mut String) {
    out.push('<');
    out.push_str(name);
    let Value::Object(map) = v else {
        // A bare scalar entry of an array: `<name>text</name>`.
        out.push('>');
        esc(&scalar(v).unwrap_or_default(), out);
        out.push_str("</");
        out.push_str(name);
        out.push('>');
        return;
    };
    for (k, val) in map {
        if k == "value" {
            continue;
        }
        if let Some(text) = scalar(val) {
            out.push(' ');
            out.push_str(k);
            out.push_str("=\"");
            esc(&text, out);
            out.push('"');
        }
    }
    let text = map.get("value").and_then(scalar);
    let has_children = map.iter().any(|(k, val)| {
        k != "value" && matches!(val, Value::Object(_))
            || matches!(val, Value::Array(a) if !a.is_empty())
    });
    if text.is_none() && !has_children {
        out.push_str("/>");
        return;
    }
    out.push('>');
    if let Some(t) = text {
        esc(&t, out);
    }
    for (k, val) in map {
        match val {
            Value::Object(_) if k != "value" => element(k, val, out),
            Value::Array(items) => {
                for item in items {
                    element(k, item, out);
                }
            }
            _ => {}
        }
    }
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

/// The whole document for the envelope object (`status`, `version`, ... and the payload).
pub fn document(envelope: &Value) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let mut root = envelope.clone();
    if let Value::Object(m) = &mut root {
        m.insert(
            "xmlns".into(),
            Value::String("http://subsonic.org/restapi".into()),
        );
    }
    element("subsonic-response", &root, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn attributes_children_and_text() {
        let v = json!({"status": "ok", "a": {"x": 1, "b": [{"id": "1&2"}, {"id": "3"}], "value": "t<"}});
        let x = document(&v);
        assert!(
            x.contains("<a x=\"1\">t&lt;<b id=\"1&amp;2\"/><b id=\"3\"/></a>"),
            "{x}"
        );
        assert!(x.contains("status=\"ok\""));
    }
}
