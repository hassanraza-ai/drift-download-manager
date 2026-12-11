use cssparser::{ParseError, Parser, Token, serialize_string};
use drift_core::Result;
use std::ops::Range;

struct Reference {
    range: Range<usize>,
    address: String,
    url_function: bool,
}

pub(crate) fn rewrite(
    source: &str,
    mut rewrite_url: impl FnMut(&str) -> Result<Option<String>>,
) -> Result<String> {
    let mut references = Vec::new();
    scan(&mut Parser::new(source), &mut references, 0, false);
    let mut output = String::with_capacity(source.len());
    let mut previous = 0;
    for reference in references {
        let Some(location) = rewrite_url(&reference.address)? else {
            continue;
        };
        output.push_str(&source[previous..reference.range.start]);
        if reference.url_function {
            output.push_str("url(");
        }
        serialize_string(&location, &mut output).expect("string serializer");
        if reference.url_function {
            output.push(')');
        }
        previous = reference.range.end;
    }
    output.push_str(&source[previous..]);
    Ok(output)
}

fn scan(parser: &mut Parser<'_>, found: &mut Vec<Reference>, depth: u8, image_set: bool) {
    if depth >= 32 {
        return;
    }
    let mut import = false;
    loop {
        let before = parser.position().byte_index();
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        let reference = match token {
            Token::WhiteSpace(_) | Token::Comment(_) => continue,
            Token::AtKeyword(name) if name.eq_ignore_ascii_case("import") => {
                import = true;
                continue;
            }
            Token::UnquotedUrl(url) => Some((url.to_string(), true)),
            Token::QuotedString(url) if import || image_set => Some((url.to_string(), false)),
            Token::Function(name) if name.eq_ignore_ascii_case("url") => parser
                .parse_nested_block(|inner| {
                    let text = inner.expect_string_cloned()?.to_string();
                    Ok::<_, ParseError<()>>(text)
                })
                .ok()
                .map(|value| (value, true)),
            Token::Function(_)
            | Token::CurlyBracketBlock
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock => {
                let images = matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("image-set") || name.eq_ignore_ascii_case("-webkit-image-set"));
                let _ = parser.parse_nested_block(|inner| {
                    scan(inner, found, depth + 1, images);
                    Ok::<_, ParseError<()>>(())
                });
                None
            }
            _ => None,
        };
        if let Some((address, url_function)) = reference {
            found.push(Reference {
                range: before..parser.position().byte_index(),
                address,
                url_function,
            });
        }
        import = false;
    }
}
