use winnow::combinator::*;
use winnow::PResult;
use winnow::Parser;

use crate::combinators::*;
use crate::tokens::*;

mod combinators;
pub mod tokens;

pub fn parse_input<'a>(input: &mut &'a str) -> PResult<Statement<'a>> {
    // Each parser falls back to skipping ahead, so a `/` that is not a comment
    // (`4 / 2`, `run /x/y.p`, `/{&com}* */`), a `{` with no matching `}` or an
    // unterminated quote does not end the parse.
    trim(alt((
        parse_comment,
        parse_include,
        parse_string,
        parse_run,
        skip_to_comment_or_include,
    )))
    .parse_next(input)
}

pub fn parse_procedure<'a>(input: &'a str) -> PResult<Vec<Statement<'a>>> {
    let mut iter = iterator(input, parse_input);
    let statements = iter.collect::<Vec<Statement>>();
    let _result = iter.finish();

    Ok(statements)
}

/// Parses a WebSpeed page (.htm/.html). SpeedScript sections, `<!--WSS ... -->`,
/// `<script language="SpeedScript"> ... </script>` and `` `expression` ``, are
/// parsed as ABL. The HTML between them is only searched for `{ }` includes,
/// since its quotes, apostrophes and `/*` mean nothing to ABL.
pub fn parse_webspeed<'a>(input: &'a str) -> PResult<Vec<Statement<'a>>> {
    let lower = input.to_ascii_lowercase(); // same byte offsets as `input`
    let find = |pat: &str, from: usize| lower[from..].find(pat).map(|i| i + from);
    let mut out = Vec::new();
    let html_includes = |html: &'a str, out: &mut Vec<Statement<'a>>| {
        out.extend(nested_includes(html).into_iter().map(Statement::Include));
    };
    let abl = |code: &'a str, out: &mut Vec<Statement<'a>>| {
        out.extend(parse_procedure(code).unwrap_or_default());
    };

    let mut pos = 0;
    while pos < input.len() {
        let next = [find("<!--wss", pos), find("<script", pos), find("`", pos)]
            .into_iter()
            .flatten()
            .min();
        let Some(start) = next else {
            html_includes(&input[pos..], &mut out);
            break;
        };
        html_includes(&input[pos..start], &mut out);

        if lower[start..].starts_with("<!--wss") {
            let code_start = start + "<!--wss".len();
            let end = find("-->", code_start).unwrap_or(input.len());
            abl(&input[code_start..end], &mut out);
            pos = (end + "-->".len()).min(input.len());
        } else if lower[start..].starts_with("<script") {
            let tag_end = find(">", start).map_or(input.len(), |i| i + 1);
            if lower[start..tag_end].contains("speedscript") {
                let end = find("</script", tag_end).unwrap_or(input.len());
                abl(&input[tag_end..end], &mut out);
                pos = find(">", end).map_or(input.len(), |i| i + 1);
            } else {
                // Ordinary <script>: its JavaScript is HTML as far as ABL goes.
                html_includes(&input[start..tag_end], &mut out);
                pos = tag_end;
            }
        } else {
            match find("`", start + 1) {
                Some(end) => {
                    abl(&input[start + 1..end], &mut out);
                    pos = end + 1;
                }
                None => {
                    html_includes(&input[start..], &mut out);
                    break;
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_markers_inside_strings_are_text() {
        let src = "x = \"Pay by ACH/*Credit Card\".\n{a.i}\n/* c */ {b.i}";
        assert_eq!(paths(src), vec!["a.i", "b.i"]);
    }

    #[test]
    fn includes_inside_strings() {
        assert_eq!(paths("message \"total: {a.i} ~{not.i}\". y = 'it~'s {b.i}'."), vec!["a.i", "b.i"]);
    }

    #[test]
    fn quoted_and_stray_quote_paths() {
        assert_eq!(paths("{\"my file.i\" x}\n{tt-file.i\"}"), vec!["my file.i", "tt-file.i"]);
    }

    #[test]
    fn webspeed_page() {
        let page = "<html><p>Don't \"quote\" me /* not a comment</p>\n\
            <!--WSS run first.p. {wss.i} -->\n\
            <p>it's {html.i} here</p>\n\
            <script>var s = 'x { y'; function f() { return 1; }</script>\n\
            <SCRIPT LANGUAGE=\"SpeedScript\">\n\
              /* run commented.p */ run second.p (input 'a\"b').\n\
            </script>\n\
            <td>`get-value(\"x\")`</td> <!--WSS RUN third.r. --></html>";
        let statements = parse_webspeed(page).unwrap();
        let runs: Vec<&str> = statements
            .iter()
            .filter_map(|s| match s {
                Statement::Run(t) => Some(*t),
                _ => None,
            })
            .collect();
        assert_eq!(runs, vec!["first.p", "second.p", "third.r"]);
        let includes: Vec<&str> = statements
            .iter()
            .filter_map(|s| match s {
                Statement::Include(i) => Some(i.path),
                _ => None,
            })
            .collect();
        assert!(includes.contains(&"wss.i") && includes.contains(&"html.i"), "{includes:?}");
    }

    fn runs(src: &str) -> Vec<&str> {
        parse_procedure(src)
            .unwrap()
            .into_iter()
            .filter_map(|s| match s {
                Statement::Run(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn run_statements() {
        let src = "RUN smtpmail.p (input x).\n\
                   if y then run sub/foo.r.\n\
                   Run get-glt.\n\
                   run value(prog).\n\
                   run \"quoted.p\" persistent set h.\n\
                   x-run = 1. rerun = 2. running = 3.\n\
                   message \"run notme.p\". /* run notme2.p */\n\
                   run {&prog}.\n\
                   run last";
        assert_eq!(runs(src), vec!["smtpmail.p", "sub/foo.r", "get-glt", "quoted.p", "last"]);
    }

    fn paths(src: &str) -> Vec<&str> {
        fn walk<'a>(includes: &[Include<'a>], out: &mut Vec<&'a str>) {
            for inc in includes {
                out.push(inc.path);
                walk(&inc.nested, out);
            }
        }
        let mut out = Vec::new();
        for statement in parse_procedure(src).unwrap() {
            match statement {
                Statement::Include(inc) => walk(std::slice::from_ref(&inc), &mut out),
                Statement::String { includes, .. } => walk(&includes, &mut out),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn slash_that_is_not_a_comment_does_not_stop_parsing() {
        assert_eq!(paths("{a.i}\n/{&com}* */\n{b.i}"), vec!["a.i", "b.i"]);
        assert_eq!(paths("{a.i}\n/x/cnote.p (yes).\n{b.i}"), vec!["a.i", "b.i"]);
    }

    #[test]
    fn whole_procedure() {
        let src = "/* header /* nested */ {old.i} */\n\
                   {call.gva new}\n\
                   x = 4 / 2.\n\
                   { pcontrol.i land }\n\
                   {lookup.i &global = \"{p-x.i}\"}\n\
                   message \"{1}\".\n";
        assert_eq!(paths(src), vec!["call.gva", "pcontrol.i", "lookup.i", "p-x.i"]);
    }
}
