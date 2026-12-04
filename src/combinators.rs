use winnow::ascii::{multispace0, multispace1};
use winnow::combinator::{alt, delimited, repeat_till, separated};
use winnow::error::{ErrMode, ErrorKind, ParserError};
use winnow::seq;
use winnow::stream::Stream;
use winnow::token::{any, take, take_while};
use winnow::{PResult, Parser};

use crate::tokens::Include;
use crate::Statement;

static LEFT_GULLWING: char = '{';
static RIGHT_GULLWING: char = '}';

static OPEN_COMMENT: &str = "/*";
static CLOSE_COMMENT: &str = "*/";

pub(crate) fn trim<'a, F, O, E>(inner: F) -> impl Parser<&'a str, O, E>
where
    E: ParserError<&'a str>,
    F: Parser<&'a str, O, E>,
{
    delimited(multispace0, inner, multispace0)
}

/// The text between a `{` and its matching `}`. Braces nest, so in
/// `{a.i &x = "{b.i}"}` this is `a.i &x = "{b.i}"`. `~{` and `~}` are
/// escaped braces and do not count.
pub(crate) fn between_gullwings<'a>(input: &mut &'a str) -> PResult<&'a str> {
    let start = input.checkpoint();
    if !input.starts_with(LEFT_GULLWING) {
        return Err(ErrMode::from_error_kind(input, ErrorKind::Tag));
    }
    take(1usize).parse_next(input)?;
    let mut depth = 1usize;
    let mut escaped = false;
    for (i, c) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '~' => escaped = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let inner = take(i).parse_next(input)?;
                    take(1usize).parse_next(input)?; // the closing }
                    return Ok(inner);
                }
            }
            _ => {}
        }
    }
    input.reset(&start);
    Err(ErrMode::from_error_kind(input, ErrorKind::Slice))
}

/// The file name of an include. It may be quoted (`{"my file.i" arg}`); a
/// stray quote at either end (`{tt-file.i"}`) is dropped.
pub(crate) fn parse_include_path<'a>(input: &mut &'a str) -> PResult<&'a str> {
    multispace0.parse_next(input)?;
    let path = if input.starts_with('"') {
        let end = input[1..].find('"').map_or(input.len(), |i| i + 2);
        take(end).parse_next(input)?
    } else {
        take_while(1.., |c: char| !c.is_whitespace() && c != RIGHT_GULLWING).parse_next(input)?
    };
    let path = path.trim_matches('"');
    if path.is_empty() {
        return Err(ErrMode::from_error_kind(input, ErrorKind::Slice));
    }
    Ok(path)
}

// This fails on leading whitespace, may need to fix
// Grabs comments inside the include as arguments, needs fix
pub(crate) fn parse_include_args<'a>(input: &mut &'a str) -> PResult<Vec<&'a str>> {
    let args = separated(
        0..,
        take_while(0.., |c: char| !c.is_whitespace()),
        multispace1,
    )
    .parse_next(input)?;

    Ok(args)
}

pub(crate) fn parse_include<'a>(input: &mut &'a str) -> PResult<Statement<'a>> {
    let mut between = between_gullwings(input)?;

    // Preprocessor references, not includes: `{1}` / `{10}` (include
    // arguments), `{*}` (all arguments), `{&name}` (named arguments and
    // &scoped/&global-define values). Kept as comments, as before.
    let name = between.trim_start();
    if name.starts_with('&')
        || name.starts_with('*')
        || name.chars().next().is_some_and(|c| c.is_ascii_digit())
            && name.chars().take_while(|c| !c.is_whitespace()).all(|c| c.is_ascii_digit())
    {
        return Ok(Statement::Comment(between));
    }

    let (path, _) = seq!(parse_include_path, multispace0).parse_next(&mut between)?;
    let mut args_input = between;
    let args = parse_include_args(&mut args_input)?;

    Ok(Statement::Include(Include {
        path,
        content: None,
        arguments: args,
        nested: nested_includes(between),
    }))
}

/// Includes referenced in `text` (include arguments or a string literal).
/// Comments are not recognised there: `/*` inside a string is just text.
/// Each include carries the ones nested inside it.
pub(crate) fn nested_includes(text: &str) -> Vec<Include<'_>> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(i) = find_unescaped_brace(rest) {
        rest = &rest[i..];
        let mut attempt = rest;
        match parse_include(&mut attempt) {
            Ok(Statement::Include(include)) => {
                found.push(include);
                rest = attempt;
            }
            Ok(_) => rest = attempt,
            Err(_) => rest = &rest[1..],
        }
    }
    found
}

/// Byte offset of the first `{` not escaped with `~`.
fn find_unescaped_brace(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '~' => escaped = true,
            '{' => return Some(i),
            _ => {}
        }
    }
    None
}

/// A `"..."` or `'...'` string literal. `~` escapes the next character. An
/// unterminated string fails.
pub(crate) fn parse_string<'a>(input: &mut &'a str) -> PResult<Statement<'a>> {
    let quote = match input.chars().next() {
        Some(q @ ('"' | '\'')) => q,
        _ => return Err(ErrMode::from_error_kind(input, ErrorKind::Tag)),
    };
    let body = &input[1..];
    let mut escaped = false;
    for (i, c) in body.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '~' => escaped = true,
            _ if c == quote => {
                take(1usize).parse_next(input)?;
                let text = take(i).parse_next(input)?;
                take(1usize).parse_next(input)?;
                return Ok(Statement::String {
                    text,
                    includes: nested_includes(text),
                });
            }
            _ => {}
        }
    }
    Err(ErrMode::from_error_kind(input, ErrorKind::Slice))
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '#' | '$' | '%')
}

/// Skips ahead to the next comment, include, string or RUN statement. Whole
/// words are skipped at once so `RUN` is only seen at the start of a word.
pub(crate) fn skip_to_comment_or_include<'a>(input: &mut &'a str) -> PResult<Statement<'a>> {
    let (_skipped, statement): ((), Statement<'a>) = repeat_till(
        0..,
        alt((take_while(1.., is_word_char).void(), any.void())),
        alt((parse_comment, parse_include, parse_string, parse_run)),
    )
    .parse_next(input)?;

    Ok(statement)
}

/// `RUN target`, where the keyword is any case and must stand alone.
pub(crate) fn parse_run<'a>(input: &mut &'a str) -> PResult<Statement<'a>> {
    let start = input.checkpoint();
    let keyword_ok = input.get(..3).is_some_and(|k| k.eq_ignore_ascii_case("run"))
        && input[3..].starts_with(|c: char| c.is_whitespace());
    if !keyword_ok {
        return Err(ErrMode::from_error_kind(input, ErrorKind::Tag));
    }
    take(3usize).parse_next(input)?;
    multispace1.parse_next(input)?;
    let target: &str = take_while(1.., |c: char| {
        !c.is_whitespace() && !matches!(c, '(' | ',' | ':' | '{' | '}' | '\'')
    })
    .parse_next(input)?;
    // A trailing period ends the statement; quotes may wrap the name.
    let target = target.trim_end_matches('.').trim_matches('"');
    let dynamic = target.eq_ignore_ascii_case("value") || target.starts_with('&');
    if target.is_empty() || dynamic {
        input.reset(&start);
        return Err(ErrMode::from_error_kind(input, ErrorKind::Verify));
    }
    Ok(Statement::Run(target))
}

/// A `/* */` comment. ABL comments nest, so `/* a /* b */ c */` is one comment.
/// An unterminated comment runs to the end of the input.
pub(crate) fn parse_comment<'a>(input: &mut &'a str) -> PResult<Statement<'a>> {
    if !input.starts_with(OPEN_COMMENT) {
        return Err(ErrMode::from_error_kind(input, ErrorKind::Tag));
    }
    take(OPEN_COMMENT.len()).parse_next(input)?;
    let mut depth = 1usize;
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(OPEN_COMMENT.as_bytes()) {
            depth += 1;
            i += 2;
        } else if bytes[i..].starts_with(CLOSE_COMMENT.as_bytes()) {
            depth -= 1;
            if depth == 0 {
                let comment = take(i).parse_next(input)?;
                take(CLOSE_COMMENT.len()).parse_next(input)?;
                return Ok(Statement::Comment(comment));
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    let comment = take(input.len()).parse_next(input)?;
    Ok(Statement::Comment(comment))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_between_gullwings() {
        assert_eq!(between_gullwings(&mut "{ include.i }"), Ok(" include.i "));
        assert_eq!(between_gullwings(&mut "{include.i}"), Ok("include.i"));
        assert_eq!(
            between_gullwings(&mut "{ include.i &val1 &val2 &val3 }"),
            Ok(" include.i &val1 &val2 &val3 ")
        );
        assert_eq!(
            between_gullwings(&mut "{include.i &val1 &val2 &val3}"),
            Ok("include.i &val1 &val2 &val3")
        );
    }

    #[test]
    fn test_parse_include_path() {
        assert_eq!(parse_include_path(&mut "include.i a"), Ok("include.i"));
        assert_eq!(parse_include_path(&mut " include.i a"), Ok("include.i"));
        assert_eq!(
            parse_include_path(&mut "include.i &val1 &val2 &val3"),
            Ok("include.i")
        );
        assert_eq!(
            parse_include_path(&mut " include.i &val1 &val2 &val3 "),
            Ok("include.i")
        );
    }

    #[test]
    fn test_parse_include_args() {
        assert_eq!(
            parse_include_args(&mut "&val1 &val2 &val3"),
            Ok(vec!["&val1", "&val2", "&val3"])
        );
        assert_eq!(
            parse_include_args(&mut "val1 val2 val3 "),
            Ok(vec!["val1", "val2", "val3", ""])
        );
        assert_eq!(parse_include_args(&mut "1 2 3"), Ok(vec!["1", "2", "3"]));
    }

    #[test]
    fn test_parse_include() {
        assert_eq!(
            parse_include(&mut "{ include.i }"),
            Ok(Statement::Include(Include {
                path: "include.i",
                content: None,
                arguments: vec![""],
                nested: vec![],
            }))
        );
        assert_eq!(
            parse_include(&mut "{ include.i &val1 &val2 &val3 }"),
            Ok(Statement::Include(Include {
                path: "include.i",
                content: None,
                arguments: vec!["&val1", "&val2", "&val3", ""],
                nested: vec![],
            }))
        );
    }

    #[test]
    fn test_between_gullwings_nests_and_escapes() {
        assert_eq!(
            between_gullwings(&mut r#"{a.i &x = "{b.i}"} rest"#),
            Ok(r#"a.i &x = "{b.i}""#)
        );
        assert_eq!(between_gullwings(&mut "{a.i ~} x} rest"), Ok("a.i ~} x"));
        assert!(between_gullwings(&mut "{a.i {b.i}").is_err());
    }

    #[test]
    fn test_parse_include_leading_space_with_args() {
        let Ok(Statement::Include(inc)) = parse_include(&mut "{ prsec3.i  v-empno }") else {
            panic!("not an include");
        };
        assert_eq!(inc.path, "prsec3.i");
        assert_eq!(inc.arguments, vec!["v-empno", ""]);
    }

    #[test]
    fn test_parse_include_nested_in_arguments() {
        let Ok(Statement::Include(inc)) =
            parse_include(&mut r#"{lookup.i &file = "x" &global = "{p-glse.i}" &other = "{ c.i {d.i} }"}"#)
        else {
            panic!("not an include");
        };
        assert_eq!(inc.path, "lookup.i");
        let nested: Vec<&str> = inc.nested.iter().map(|n| n.path).collect();
        assert_eq!(nested, vec!["p-glse.i", "c.i"]);
        assert_eq!(inc.nested[1].nested[0].path, "d.i");
    }

    #[test]
    fn test_preprocessor_references_are_not_includes() {
        for src in ["{1}", "{12}", "{*}", "{&file}", "{ &com }"] {
            assert!(
                matches!(parse_include(&mut { src }), Ok(Statement::Comment(_))),
                "{src}"
            );
        }
        assert!(matches!(parse_include(&mut "{1099.i}"), Ok(Statement::Include(_))));
    }

    #[test]
    fn test_parse_comment_nests() {
        let mut input = "/* a /* {b.i} */ c */ {d.i}";
        assert_eq!(parse_comment(&mut input), Ok(Statement::Comment(" a /* {b.i} */ c ")));
        assert_eq!(input, " {d.i}");
        let mut unterminated = "/* a {b.i}";
        assert_eq!(parse_comment(&mut unterminated), Ok(Statement::Comment(" a {b.i}")));
        assert_eq!(unterminated, "");
    }
}
