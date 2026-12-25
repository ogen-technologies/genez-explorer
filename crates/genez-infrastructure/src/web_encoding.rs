//! Bounded conversion at the byte/String network boundary. Binary resources
//! deliberately bypass this module so Servo sees their original encoded bytes.
//!
//! HTML precedence follows BOM > HTTP charset > first 1024-byte prescan:
//! https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
//! Decoders and aliases follow https://encoding.spec.whatwg.org/ through encoding_rs.
//! Without a declaration, HTML/plain text uses valid UTF-8 or Windows-1252 as a
//! compatibility heuristic, not universal language/encoding autodetection.
use encoding_rs::{CoderResult, Encoding, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252, X_USER_DEFINED};
use genez_application::{BytesResponse, FetchResponse};

const PRESCAN_BYTES: usize = 1024;

pub(crate) fn decode_text_response(
    response: &BytesResponse,
    max_utf8_bytes: usize,
) -> Result<FetchResponse, String> {
    let content_type = response.header("content-type");
    let missing_content_type = content_type.is_none();
    let mime = content_type.and_then(|value| value.parse::<mime::Mime>().ok());
    let essence = mime.as_ref().map(mime::Mime::essence_str);
    let html = content_type.is_none() || essence == Some("text/html");
    let (encoding, bom_len) = if let Some(bom) = Encoding::for_bom(&response.body) {
        bom
    } else {
        let declared = mime
            .as_ref()
            .and_then(|mime| mime.get_param(mime::CHARSET))
            .and_then(|label| Encoding::for_label(label.as_str().as_bytes()));
        let embedded = || {
            if html {
                prescan_html(&response.body)
            } else if essence == Some("text/css") {
                css_encoding(&response.body)
            } else if matches!(
                essence,
                Some("application/xhtml+xml" | "application/xml" | "text/xml")
            ) {
                xml_encoding(&response.body[..response.body.len().min(PRESCAN_BYTES)])
            } else {
                None
            }
        };
        let fallback = || {
            if (html || essence == Some("text/plain"))
                && std::str::from_utf8(&response.body).is_err()
            {
                WINDOWS_1252
            } else {
                UTF_8
            }
        };
        (declared.or_else(embedded).unwrap_or_else(fallback), 0)
    };
    let body = decode_bounded(encoding, &response.body[bom_len..], max_utf8_bytes)?;
    let mut headers = response.headers.clone();
    // A String is already Unicode. Tell the downstream byte-oriented parser
    // about its UTF-8 representation, rather than letting stale charset/meta
    // declarations decode it twice. Preserve MIME parameters and CSP headers.
    if let Some(mime) = mime.filter(is_text_mime) {
        let mut normalized = mime.essence_str().to_string();
        for (name, value) in mime.params() {
            if name != mime::CHARSET {
                normalized.push_str(&format!(
                    "; {}=\"{}\"",
                    name,
                    value.as_str().replace('\\', "\\\\").replace('"', "\\\"")
                ));
            }
        }
        normalized.push_str("; charset=utf-8");
        headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
        headers.push(("content-type".into(), normalized));
    } else if missing_content_type {
        headers.push(("content-type".into(), "text/html; charset=utf-8".into()));
    }
    // Content-Length describes the transformed String representation here.
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-length"));
    headers.push(("content-length".into(), body.len().to_string()));
    Ok(FetchResponse {
        status: response.status,
        headers,
        body,
        bytes: response.bytes,
    })
}

fn is_text_mime(mime: &mime::Mime) -> bool {
    mime.type_() == mime::TEXT
        || matches!(
            mime.essence_str(),
            "application/xhtml+xml"
                | "application/xml"
                | "application/javascript"
                | "application/ecmascript"
                | "application/json"
        )
        || mime
            .suffix()
            .is_some_and(|suffix| suffix == mime::XML || suffix == mime::JSON)
}

fn decode_bounded(
    encoding: &'static Encoding,
    mut bytes: &[u8],
    max_utf8_bytes: usize,
) -> Result<String, String> {
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut result = String::with_capacity(bytes.len().min(max_utf8_bytes));
    let mut output = [0u8; 16 * 1024];
    loop {
        let (status, read, written, _) = decoder.decode_to_utf8(bytes, &mut output, true);
        if written > max_utf8_bytes.saturating_sub(result.len()) {
            return Err("Texte décodé supérieur à 2 Mio refusé.".into());
        }
        result.push_str(
            std::str::from_utf8(&output[..written])
                .map_err(|_| "La conversion de l’encodage a échoué.".to_string())?,
        );
        bytes = &bytes[read..];
        if status == CoderResult::InputEmpty {
            return Ok(result);
        }
    }
}

fn ascii_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

fn prescan_html(bytes: &[u8]) -> Option<&'static Encoding> {
    let bytes = &bytes[..bytes.len().min(PRESCAN_BYTES)];
    if bytes.starts_with(b"<\0?\0x\0") {
        return Some(UTF_16LE);
    }
    if bytes.starts_with(b"\0<\0?\0x") {
        return Some(UTF_16BE);
    }
    prescan_meta(bytes).or_else(|| xml_encoding(bytes))
}

fn prescan_meta(bytes: &[u8]) -> Option<&'static Encoding> {
    let mut position = 0;
    while position < bytes.len() {
        let tail = &bytes[position..];
        if tail.starts_with(b"<!--") {
            position += tail.windows(3).position(|part| part == b"-->")? + 3;
            continue;
        }
        if tail.len() >= 6
            && tail[..5].eq_ignore_ascii_case(b"<meta")
            && (ascii_space(tail[5]) || tail[5] == b'/')
        {
            position += 5;
            let mut names = Vec::new();
            let mut pragma = false;
            let mut need_pragma = None;
            let mut charset = None;
            let mut has_charset = false;
            while let Some((name, value)) = attribute(bytes, &mut position).ok()? {
                if names.contains(&name) {
                    continue;
                }
                match name.as_slice() {
                    b"http-equiv" => pragma = value.eq_ignore_ascii_case(b"content-type"),
                    b"content" if !has_charset => {
                        if let Some(encoding) = extract_charset(&value) {
                            charset = Some(encoding);
                            has_charset = true;
                            need_pragma = Some(true);
                        }
                    }
                    b"charset" => {
                        charset = Encoding::for_label(&value);
                        has_charset = true;
                        need_pragma = Some(false);
                    }
                    _ => {}
                }
                names.push(name);
            }
            if let Some(encoding) = charset
                .filter(|_| need_pragma == Some(false) || (need_pragma == Some(true) && pragma))
            {
                return Some(meta_encoding(encoding));
            }
        } else if tail.first() == Some(&b'<') {
            let name_start = position + 1 + usize::from(tail.get(1) == Some(&b'/'));
            if bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic) {
                position = name_start;
                while bytes
                    .get(position)
                    .is_some_and(|byte| !ascii_space(*byte) && *byte != b'>')
                {
                    position += 1;
                }
                while attribute(bytes, &mut position).ok()?.is_some() {}
            } else if matches!(tail.get(1), Some(b'!' | b'/' | b'?')) {
                position += tail.iter().position(|byte| *byte == b'>')?;
            }
        }
        position += 1;
    }
    None
}

fn meta_encoding(encoding: &'static Encoding) -> &'static Encoding {
    if encoding == UTF_16LE || encoding == UTF_16BE {
        UTF_8
    } else if encoding == X_USER_DEFINED {
        WINDOWS_1252
    } else {
        encoding
    }
}

type Attribute = (Vec<u8>, Vec<u8>);

/// Byte-level HTML prescan attribute parser: skips quoted attributes in other
/// tags and ignores duplicate attributes, avoiding a regex over arbitrary HTML.
fn attribute(bytes: &[u8], position: &mut usize) -> Result<Option<Attribute>, ()> {
    while bytes
        .get(*position)
        .is_some_and(|byte| ascii_space(*byte) || *byte == b'/')
    {
        *position += 1;
    }
    if *bytes.get(*position).ok_or(())? == b'>' {
        return Ok(None);
    }
    let mut name = Vec::new();
    loop {
        let byte = *bytes.get(*position).ok_or(())?;
        if byte == b'=' && !name.is_empty() {
            break;
        }
        if ascii_space(byte) || matches!(byte, b'/' | b'>') {
            break;
        }
        name.push(byte.to_ascii_lowercase());
        *position += 1;
    }
    while bytes.get(*position).is_some_and(|byte| ascii_space(*byte)) {
        *position += 1;
    }
    if *bytes.get(*position).ok_or(())? != b'=' {
        return Ok(Some((name, Vec::new())));
    }
    *position += 1;
    while bytes.get(*position).is_some_and(|byte| ascii_space(*byte)) {
        *position += 1;
    }
    let first = *bytes.get(*position).ok_or(())?;
    let quote = matches!(first, b'\'' | b'"').then_some(first);
    if quote.is_some() {
        *position += 1;
    }
    let mut value = Vec::new();
    loop {
        let byte = *bytes.get(*position).ok_or(())?;
        if quote == Some(byte) {
            *position += 1;
            return Ok(Some((name, value)));
        }
        if quote.is_none() && (ascii_space(byte) || byte == b'>') {
            return Ok(Some((name, value)));
        }
        value.push(byte.to_ascii_lowercase());
        *position += 1;
    }
}

/// HTML's legacy content= declaration does not require the whole value to be a
/// valid MIME type, so it is intentionally distinct from the HTTP MIME parser.
fn extract_charset(value: &[u8]) -> Option<&'static Encoding> {
    let mut position = 0;
    while position + 7 <= value.len() {
        let found = value[position..]
            .windows(7)
            .position(|part| part.eq_ignore_ascii_case(b"charset"))?;
        position += found + 7;
        while value.get(position).is_some_and(|byte| ascii_space(*byte)) {
            position += 1;
        }
        if value.get(position) != Some(&b'=') {
            continue;
        }
        position += 1;
        while value.get(position).is_some_and(|byte| ascii_space(*byte)) {
            position += 1;
        }
        let first = *value.get(position)?;
        let label = if matches!(first, b'\'' | b'"') {
            position += 1;
            let end = value[position..].iter().position(|byte| *byte == first)?;
            &value[position..position + end]
        } else {
            let end = value[position..]
                .iter()
                .position(|byte| ascii_space(*byte) || *byte == b';')
                .unwrap_or(value.len() - position);
            &value[position..position + end]
        };
        return Encoding::for_label(label);
    }
    None
}

fn css_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    // CSS Syntax requires this exact initial byte sequence (not an at-rule
    // found later in a stylesheet); HTTP charset and BOM already take priority.
    let tail = bytes
        .get(..bytes.len().min(PRESCAN_BYTES))?
        .strip_prefix(b"@charset \"")?;
    let end = tail.windows(2).position(|part| part == b"\";")?;
    Encoding::for_label(&tail[..end]).map(|encoding| {
        if encoding == UTF_16LE || encoding == UTF_16BE {
            UTF_8
        } else {
            encoding
        }
    })
}

fn xml_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    let declaration = bytes.strip_prefix(b"<?xml")?;
    let declaration = &declaration[..declaration.iter().position(|byte| *byte == b'>')?];
    let mut position = declaration
        .windows(8)
        .position(|part| part == b"encoding")?
        + 8;
    while declaration.get(position).is_some_and(|byte| *byte <= b' ') {
        position += 1;
    }
    if declaration.get(position) != Some(&b'=') {
        return None;
    }
    position += 1;
    while declaration.get(position).is_some_and(|byte| *byte <= b' ') {
        position += 1;
    }
    let quote = *declaration.get(position)?;
    if !matches!(quote, b'\'' | b'"') {
        return None;
    }
    position += 1;
    let end = declaration[position..]
        .iter()
        .position(|byte| *byte == quote)?;
    let label = &declaration[position..position + end];
    if label.iter().any(|byte| *byte <= b' ') {
        return None;
    }
    Encoding::for_label(label).map(|encoding| {
        if encoding == UTF_16LE || encoding == UTF_16BE {
            UTF_8
        } else {
            encoding
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8], content_type: Option<&str>) -> FetchResponse {
        decode_text_response(
            &BytesResponse {
                status: 200,
                headers: content_type
                    .map(|value| vec![("content-type".into(), value.into())])
                    .unwrap_or_default(),
                body: bytes.to_vec(),
                bytes: bytes.len() as u64,
            },
            2 * 1024 * 1024,
        )
        .unwrap()
    }

    #[test]
    fn http_charset_wins_over_conflicting_google_style_meta_and_is_normalized() {
        let source = b"<meta charset=UTF-8><p>Recherche avanc\xe9e \x80</p>";
        let response = decode(source, Some("Text/HTML; Charset=\"ISO-8859-1\""));
        assert!(response.body.ends_with("<p>Recherche avancée €</p>"));
        assert_eq!(
            response.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(response.bytes, source.len() as u64);
        assert_eq!(
            response.header("content-length"),
            Some(response.body.len().to_string().as_str())
        );
    }

    #[test]
    fn decoding_keeps_original_document_bytes_and_charset_for_native_forms() {
        let source = b"<meta charset=UTF-8><form><input name=ie value=ISO-8859-1><input name=q></form><p>Recherche avanc\xe9e</p>";
        let original = BytesResponse {
            status: 200,
            headers: vec![(
                "content-type".into(),
                "text/html; charset=ISO-8859-1".into(),
            )],
            body: source.to_vec(),
            bytes: source.len() as u64,
        };
        let decoded = decode_text_response(&original, 2 * 1024 * 1024).unwrap();
        assert!(decoded.body.contains("Recherche avancée"));
        assert_eq!(
            decoded.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(original.body, source);
        assert_eq!(
            original.header("content-type"),
            Some("text/html; charset=ISO-8859-1")
        );
    }

    #[test]
    fn boms_override_http_and_are_removed_for_utf8_and_both_utf16_endiannesses() {
        assert_eq!(
            decode(
                b"\xef\xbb\xbf\xc3\xa9",
                Some("text/html; charset=windows-1252")
            )
            .body,
            "é"
        );
        for (bom, bytes) in [
            (b"\xff\xfe".as_slice(), [0xe9, 0]),
            (b"\xfe\xff".as_slice(), [0, 0xe9]),
        ] {
            let mut input = bom.to_vec();
            input.extend(bytes);
            assert_eq!(decode(&input, Some("text/html; charset=utf-8")).body, "é");
        }
    }

    #[test]
    fn html_prescan_handles_case_order_quotes_pragma_comments_and_duplicate_attributes() {
        for prefix in [
            "<MeTa CHARSET='windows-1252'>",
            "<meta content='text/html; charset=windows-1252' HTTP-EQUIV=Content-Type>",
            "<meta http-equiv='Content-Type' content='text/html; charset = \"windows-1252\"'>",
            "<!-- <meta charset=utf-8> --><meta charset=windows-1252>",
            "<div title='<meta charset=utf-8>'><meta charset=windows-1252>",
            "<meta charset=windows-1252 charset=utf-8>",
        ] {
            let mut source = prefix.as_bytes().to_vec();
            source.extend_from_slice(b"\xe9");
            assert!(
                decode(&source, Some("text/html")).body.ends_with('é'),
                "{prefix}"
            );
        }
        assert_eq!(
            prescan_html(b"<meta content='text/html; charset=shift_jis'>"),
            None
        );
        assert_eq!(
            prescan_html(b"<meta charset='invalid'><meta charset=shift_jis>"),
            Some(encoding_rs::SHIFT_JIS)
        );
        assert_eq!(prescan_html(b"<meta charset=utf-16>"), Some(UTF_8));
        assert_eq!(
            prescan_html(b"<meta charset=x-user-defined>"),
            Some(WINDOWS_1252)
        );
    }

    #[test]
    fn html_prescan_is_bounded_and_incomplete_or_unrecognized_declarations_are_ignored() {
        let mut late = vec![b' '; PRESCAN_BYTES];
        late.extend_from_slice(b"<meta charset=shift_jis>");
        assert_eq!(prescan_html(&late), None);
        for source in [
            b"<meta charset='shift_jis".as_slice(),
            b"<!-- <meta charset=shift_jis>",
            b"<metadata charset=shift_jis>",
            b"<meta charset=shift_jis",
        ] {
            assert_eq!(prescan_html(source), None);
        }
    }

    #[test]
    fn legacy_shift_jis_aliases_and_invalid_utf8_use_standard_replacement() {
        assert_eq!(
            decode(
                &[0x93, 0xfa, 0x96, 0x7b],
                Some("text/plain; charset=Shift_JIS")
            )
            .body,
            "日本"
        );
        assert_eq!(
            decode(b"a\xffb", Some("text/html; charset=utf-8")).body,
            "a\u{fffd}b"
        );
        assert_eq!(decode(b"caf\xe9", Some("text/plain")).body, "café");
        assert_eq!(
            decode(
                "café".as_bytes(),
                Some("text/html; charset=unknown-encoding")
            )
            .body,
            "café"
        );
    }

    #[test]
    fn css_charset_and_xml_declarations_are_not_confused_with_html_meta() {
        assert!(decode(
            b"@charset \"windows-1252\"; p::before{content:'\xe9'}",
            Some("text/css")
        )
        .body
        .contains('é'));
        assert_eq!(
            decode(
                b"<?xml encoding='windows-1252'?><p>\xe9</p>",
                Some("application/xhtml+xml")
            )
            .body,
            "<?xml encoding='windows-1252'?><p>é</p>"
        );
        assert_eq!(
            css_encoding(b" /* comment */ @charset \"windows-1252\";"),
            None
        );
        assert_eq!(
            prescan_html(b"<?xml encoding='windows-1252'?><html>"),
            Some(WINDOWS_1252)
        );
    }

    #[test]
    fn transcode_expansion_is_bounded_and_security_headers_are_retained() {
        let bytes = vec![0x80; 10];
        assert!(decode_text_response(
            &BytesResponse {
                status: 200,
                headers: vec![(
                    "content-type".into(),
                    "text/html; charset=windows-1252".into()
                )],
                body: bytes,
                bytes: 10
            },
            29
        )
        .is_err());
        let result = decode_text_response(
            &BytesResponse {
                status: 200,
                headers: vec![
                    (
                        "content-type".into(),
                        "text/html; charset=windows-1252; custom=\"a;b\"".into(),
                    ),
                    ("content-length".into(), "1".into()),
                    ("content-security-policy".into(), "script-src 'none'".into()),
                ],
                body: vec![0xe9],
                bytes: 1,
            },
            10,
        )
        .unwrap();
        assert_eq!(result.body, "é");
        assert_eq!(
            result.header("content-security-policy"),
            Some("script-src 'none'")
        );
        assert_eq!(result.header("content-length"), Some("2"));
        assert_eq!(
            result.header("content-type"),
            Some("text/html; custom=\"a;b\"; charset=utf-8")
        );
    }

    #[test]
    #[ignore = "requires an external response captured with curl; paths supplied through GENEZ_TEST_*_FIXTURE"]
    fn captured_google_response_decodes_french_without_mojibake() {
        let body = std::fs::read(std::env::var("GENEZ_TEST_HTML_FIXTURE").unwrap()).unwrap();
        let raw_headers =
            std::fs::read_to_string(std::env::var("GENEZ_TEST_HEADERS_FIXTURE").unwrap()).unwrap();
        // curl -L stores every redirect header block; only the final response
        // describes the captured body (the redirect is UTF-8, Google is Latin-1).
        let mut headers = Vec::new();
        for line in raw_headers.lines() {
            if line.starts_with("HTTP/") {
                headers.clear();
            } else if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_string(), value.trim().to_string()));
            }
        }
        let original = BytesResponse {
            status: 200,
            bytes: body.len() as u64,
            body,
            headers,
        };
        let response = decode_text_response(&original, 2 * 1024 * 1024).unwrap();
        assert!(original
            .body
            .windows(b"Recherche avanc\xe9e".len())
            .any(|window| window == b"Recherche avanc\xe9e"));
        assert!(original
            .header("content-type")
            .unwrap()
            .contains("ISO-8859-1"));
        assert!(response.body.contains("Recherche avancée"));
        assert!(!response.body.contains("Recherche avanc\u{fffd}e"));
        assert_eq!(
            response.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        if let Ok(path) = std::env::var("GENEZ_TEST_DECODED_OUTPUT") {
            std::fs::write(path, response.body).unwrap();
        }
    }
}
