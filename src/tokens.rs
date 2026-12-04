#[derive(Clone, Debug, PartialEq)]
pub enum Statement<'a> {
    Procedure(Box<Vec<Statement<'a>>>),
    Function(Box<Vec<Statement<'a>>>),
    Include(Include<'a>),
    Comment(&'a str),
    /// `RUN name`: the program or internal procedure name as written, e.g.
    /// `smtpmail.p`, `sub/foo.r` or `get-glt`. `RUN VALUE(...)` is not
    /// reported because its target is only known at run time.
    Run(&'a str),
    /// A string literal (without its quotes). The preprocessor expands
    /// includes inside strings, so they are collected here.
    String {
        text: &'a str,
        includes: Vec<Include<'a>>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Include<'a> {
    pub path: &'a str,
    pub content: Option<&'a str>,
    pub arguments: Vec<&'a str>,
    /// Includes referenced inside this one's arguments, e.g. the `b.i` in
    /// `{a.i &global = "{b.i}"}`. The preprocessor expands those too.
    pub nested: Vec<Include<'a>>,
}

impl Default for Include<'_> {
    fn default() -> Self {
        Self {
            path: "",
            content: None,
            arguments: Vec::new(),
            nested: Vec::new(),
        }
    }
}
