//! Checks a Python call against a function's parameter list: would the call
//! raise `TypeError` (missing, extra or unknown arguments) with this
//! signature? Used to report which call sites a signature change breaks.

/// One parameter of a `def`.
#[derive(Debug, Clone, PartialEq)]
struct Param {
    name: String,
    has_default: bool,
    kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    PositionalOnly,
    PositionalOrKeyword,
    KeywordOnly,
    VarArgs,
    VarKw,
}

/// Result of checking one call.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Ok,
    /// The call raises `TypeError`; the reason names the argument.
    Breaks(String),
}

/// Checks `call` (text containing `name(...)`) against the `def` in
/// `def_text`. `bound` is true when the first parameter is supplied
/// implicitly (`self` / `cls` of a method called on an instance or class).
/// Returns `None` when either side cannot be read with certainty
/// (`*args` / `**kwargs` unpacking at the call, unparsable text).
pub fn check_python(def_text: &str, name: &str, bound: bool, call: &str) -> Option<Verdict> {
    // A decorator other than the known pass-through ones may change the
    // signature callers see.
    if decorators(def_text).iter().any(|d| !PASS_THROUGH.contains(&d.as_str())) {
        return None;
    }
    let mut params = parse_params(def_text, name)?;
    if bound && !params.is_empty() && matches!(params[0].kind, Kind::PositionalOnly | Kind::PositionalOrKeyword) {
        params.remove(0);
    }
    let args = call_args(call, name)?;
    if args.iter().any(|a| has_word(a, "lambda")) {
        return None; // a lambda's own commas would be read as argument separators
    }
    let mut positional = 0usize;
    let mut keywords: Vec<String> = Vec::new();
    for a in &args {
        let a = a.trim();
        if a.starts_with('*') {
            return None; // unpacking: argument count is not known statically
        }
        match keyword_name(a) {
            Some(k) => keywords.push(k),
            None => positional += 1,
        }
    }
    let has_varargs = params.iter().any(|p| p.kind == Kind::VarArgs);
    let has_varkw = params.iter().any(|p| p.kind == Kind::VarKw);
    let pos_params: Vec<&Param> = params
        .iter()
        .filter(|p| matches!(p.kind, Kind::PositionalOnly | Kind::PositionalOrKeyword))
        .collect();
    if positional > pos_params.len() && !has_varargs {
        return Some(Verdict::Breaks(format!(
            "passes {positional} positional argument{}, the function takes at most {}",
            if positional == 1 { "" } else { "s" },
            pos_params.len()
        )));
    }
    for k in &keywords {
        match params.iter().find(|p| &p.name == k) {
            Some(p) if p.kind == Kind::PositionalOnly && !has_varkw => {
                return Some(Verdict::Breaks(format!("passes `{k}` by keyword, but it is positional-only")))
            }
            Some(p) if matches!(p.kind, Kind::PositionalOrKeyword | Kind::KeywordOnly) => {
                if pos_params.iter().take(positional).any(|q| &q.name == k) {
                    return Some(Verdict::Breaks(format!("passes `{k}` both by position and by keyword")));
                }
            }
            _ if has_varkw => {}
            _ => return Some(Verdict::Breaks(format!("passes keyword `{k}`, which the function does not accept"))),
        }
    }
    for (i, p) in pos_params.iter().enumerate() {
        if !p.has_default && i >= positional && !keywords.contains(&p.name) {
            return Some(Verdict::Breaks(format!("does not pass required argument `{}`", p.name)));
        }
    }
    for p in params.iter().filter(|p| p.kind == Kind::KeywordOnly && !p.has_default) {
        if !keywords.contains(&p.name) {
            return Some(Verdict::Breaks(format!("does not pass required keyword argument `{}`", p.name)));
        }
    }
    Some(Verdict::Ok)
}

/// Decorators that leave the parameter list callers see unchanged.
const PASS_THROUGH: &[&str] = &[
    "staticmethod", "classmethod", "abstractmethod", "abc.abstractmethod", "override",
    "typing.override", "functools.cache", "cache", "functools.lru_cache", "lru_cache",
    "functools.wraps", "builtins.staticmethod", "builtins.classmethod",
];

/// Names of the decorators above the `def` (`@functools.lru_cache(maxsize=2)`
/// gives `functools.lru_cache`), with trailing comments removed.
pub fn decorators(def_text: &str) -> Vec<String> {
    def_text
        .lines()
        .map(str::trim)
        .take_while(|l| !l.starts_with("def ") && !l.starts_with("async def "))
        .filter_map(|l| l.strip_prefix('@'))
        .map(|d| {
            d.split(|c: char| c == '(' || c == '#' || c.is_whitespace()).next().unwrap_or("").to_string()
        })
        .collect()
}

/// True when the decorators make it a static method (no implicit first argument).
pub fn is_staticmethod(def_text: &str) -> bool {
    decorators(def_text).iter().any(|d| d == "staticmethod" || d == "builtins.staticmethod")
}

/// True when the decorators make it a class method (`cls` supplied implicitly).
pub fn is_classmethod(def_text: &str) -> bool {
    decorators(def_text).iter().any(|d| d == "classmethod" || d == "builtins.classmethod")
}

/// The full parameter list of `def name(...)`, whitespace collapsed; used to
/// tell whether a signature changed when it spans several lines.
pub fn param_text(def_text: &str, name: &str) -> Option<String> {
    let at = find_def(def_text, name)?;
    let open = at + def_text[at..].find('(')?;
    let inner = balanced(def_text, open)?;
    Some(inner.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn has_word(text: &str, word: &str) -> bool {
    let b = text.as_bytes();
    text.match_indices(word).any(|(i, _)| {
        let before = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let j = i + word.len();
        let after = j >= b.len() || !(b[j].is_ascii_alphanumeric() || b[j] == b'_');
        before && after
    })
}

/// True when the quote at byte `i` is escaped (an odd number of backslashes before it).
fn escaped(b: &[u8], i: usize) -> bool {
    let mut n = 0;
    while n < i && b[i - 1 - n] == b'\\' {
        n += 1;
    }
    n % 2 == 1
}

fn parse_params(def_text: &str, name: &str) -> Option<Vec<Param>> {
    let at = find_def(def_text, name)?;
    let open = at + def_text[at..].find('(')?;
    let inner = balanced(def_text, open)?;
    if has_word(inner, "lambda") {
        return None;
    }
    let mut out = Vec::new();
    let mut kind = Kind::PositionalOrKeyword;
    for raw in split_top(inner) {
        let p = raw.trim();
        if p.is_empty() {
            continue;
        }
        if p == "/" {
            for q in out.iter_mut() {
                let q: &mut Param = q;
                q.kind = Kind::PositionalOnly;
            }
            continue;
        }
        if p == "*" {
            kind = Kind::KeywordOnly;
            continue;
        }
        let (decl, has_default) = match top_level_eq(p) {
            Some(i) => (&p[..i], true),
            None => (p, false),
        };
        let decl = decl.split(':').next().unwrap_or("").trim();
        if let Some(n) = decl.strip_prefix("**") {
            out.push(Param { name: n.trim().to_string(), has_default: true, kind: Kind::VarKw });
        } else if let Some(n) = decl.strip_prefix('*') {
            out.push(Param { name: n.trim().to_string(), has_default: true, kind: Kind::VarArgs });
            kind = Kind::KeywordOnly;
        } else {
            out.push(Param { name: decl.to_string(), has_default, kind });
        }
    }
    Some(out)
}

/// Byte offset of `def name` in the text.
fn find_def(text: &str, name: &str) -> Option<usize> {
    let pat = format!("def {name}");
    let mut from = 0;
    while let Some(i) = text[from..].find(&pat) {
        let at = from + i;
        let after = text[at + pat.len()..].chars().next();
        if matches!(after, Some('(') | Some(' ') | Some('[')) {
            return Some(at);
        }
        from = at + pat.len();
    }
    None
}

/// The arguments of the first call to `name` in `call` (whole word, so
/// `x.name(` and `name(` match but `rename(` does not).
fn call_args(call: &str, name: &str) -> Option<Vec<String>> {
    let b = call.as_bytes();
    let mut from = 0;
    while let Some(i) = call[from..].find(name) {
        let at = from + i;
        let before_ok = at == 0 || !(b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_');
        let mut j = at + name.len();
        while j < b.len() && b[j] == b' ' {
            j += 1;
        }
        if before_ok && j < b.len() && b[j] == b'(' {
            let inner = balanced(call, j)?;
            return Some(split_top(inner).into_iter().filter(|a| !a.trim().is_empty()).collect());
        }
        from = at + name.len();
    }
    None
}

/// Text between the parenthesis at `open` and its match.
fn balanced(text: &str, open: usize) -> Option<&str> {
    let b = text.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    for i in open..b.len() {
        let c = b[i];
        if let Some(q) = quote {
            if c == q && !escaped(b, i) {
                quote = None;
            }
            continue;
        }
        match c {
            b'"' | b'\'' => quote = Some(c),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[open + 1..i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Splits on commas that are not inside brackets or strings.
fn split_top(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut slashes = 0usize;
    for c in s.chars() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q && slashes % 2 == 0 {
                quote = None;
            }
            slashes = if c == '\\' { slashes + 1 } else { 0 };
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.push(cur);
    out
}

/// Index of a top-level `=` that is an assignment (not `==`, `<=`, `>=`, `!=`).
fn top_level_eq(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    for i in 0..b.len() {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = if i > 0 { b[i - 1] } else { b' ' };
                let next = b.get(i + 1).copied().unwrap_or(b' ');
                if next != b'=' && !matches!(prev, b'=' | b'<' | b'>' | b'!') {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// `name=value` → `name`.
fn keyword_name(arg: &str) -> Option<String> {
    let i = top_level_eq(arg)?;
    let k = arg[..i].trim();
    (!k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_')).then(|| k.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(def: &str, call: &str) -> Option<Verdict> {
        check_python(def, "f", false, call)
    }

    #[test]
    fn required_argument_missing() {
        assert_eq!(v("def f(req):", "x = f()"), Some(Verdict::Breaks("does not pass required argument `req`".into())));
        assert_eq!(v("def f(req):", "f(req=r)"), Some(Verdict::Ok));
        assert_eq!(v("def f(req):", "m.f(r)"), Some(Verdict::Ok));
    }

    #[test]
    fn keywords_defaults_and_unpacking() {
        assert_eq!(v("def f(a, b=1, *, c):", "f(1, c=2)"), Some(Verdict::Ok));
        assert!(matches!(v("def f(a, b=1, *, c):", "f(1)"), Some(Verdict::Breaks(_))));
        assert!(matches!(v("def f(a):", "f(1, 2)"), Some(Verdict::Breaks(_))));
        assert!(matches!(v("def f(a):", "f(b=1)"), Some(Verdict::Breaks(_))));
        assert_eq!(v("def f(a, **kw):", "f(1, b=1)"), Some(Verdict::Ok));
        assert_eq!(v("def f(a):", "f(*xs)"), None);
        assert_eq!(v("def f(a: Dict[str, int] = {}, b=(1, 2)):", "f(x == y)"), Some(Verdict::Ok));
    }

    #[test]
    fn review_cases() {
        // lambda arguments and defaults are not split at their commas
        assert_eq!(v("def f(a, b):", "f(lambda x, y: x)"), None);
        assert_eq!(v("def f(a=lambda x, y: 0):", "f()"), None);
        // positional-only name passed by keyword lands in **kw
        assert_eq!(v("def f(a, /, b=0, **kw):", "f(1, a=2)"), Some(Verdict::Ok));
        // unknown decorators may change the signature
        assert_eq!(v("@wrapper\ndef f(a, b):", "f(1)"), None);
        assert_eq!(v("@staticmethod  # helper\ndef f(a, b=0):", "f(1)"), Some(Verdict::Ok));
        // an escaped backslash before a closing quote ends the string
        assert_eq!(v("def f(a, b):", r#"f("\\", 2)"#), Some(Verdict::Ok));
        assert!(is_staticmethod("@staticmethod  # note\ndef f(x):"));
        assert_eq!(param_text("def f(\n    a,\n    b,\n):", "f").as_deref(), Some("a, b,"));
    }

    #[test]
    fn bound_methods_skip_self() {
        assert_eq!(check_python("def f(self, x):", "f", true, "obj.f(1)"), Some(Verdict::Ok));
        assert!(matches!(check_python("def f(self, x):", "f", true, "obj.f()"), Some(Verdict::Breaks(_))));
    }
}
