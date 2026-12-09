//! Emmet: short abbreviations that `Tab` turns into HTML, JSX or CSS.
//!
//! - HTML/JSX: `ul>li.item$*3`, `div#app.card>h1{Title}+p`, `a[href=#]`, `(header>nav)+main`,
//!   `.box` (implicit tags), `!` (HTML document), `lorem10`, `input:email`, `link:css`.
//! - CSS: `m10-20` → `margin: 10px 20px;`, `w100p`, `df`, `jcc`, `posa`, `c#333`, `bgc#fff`.
//!
//! The result is a snippet body (`$1`, `$2` … are the empty places `Tab` visits), inserted with
//! the same machinery as snippets.

/// Where the abbreviation is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Html,
    /// JSX/TSX: `className`, `htmlFor`, `<img />`.
    Jsx,
    Css,
}

/// The Emmet mode of a file (by language name and extension).
pub fn mode_for(language: &str, ext: &str) -> Option<Mode> {
    match (language, ext) {
        ("HTML" | "PHP", _) | (_, "vue" | "svelte" | "astro" | "xml" | "xhtml") => Some(Mode::Html),
        ("TSX", _) | (_, "jsx" | "tsx") => Some(Mode::Jsx),
        ("JavaScript", _) => Some(Mode::Jsx),
        ("CSS", _) | (_, "scss" | "less" | "sass") => Some(Mode::Css),
        _ => None,
    }
}

const TAGS: &[&str] = &[
    "a", "abbr", "address", "area", "article", "aside", "audio", "b", "base", "bdi", "bdo", "blockquote", "body", "br",
    "button", "canvas", "caption", "cite", "code", "col", "colgroup", "data", "datalist", "dd", "del", "details", "dfn",
    "dialog", "div", "dl", "dt", "em", "embed", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3",
    "h4", "h5", "h6", "head", "header", "hgroup", "hr", "html", "i", "iframe", "img", "input", "ins", "kbd", "label",
    "legend", "li", "link", "main", "map", "mark", "menu", "meta", "meter", "nav", "noscript", "object", "ol",
    "optgroup", "option", "output", "p", "param", "picture", "pre", "progress", "q", "rp", "rt", "ruby", "s", "samp",
    "script", "search", "section", "select", "slot", "small", "source", "span", "strong", "style", "sub", "summary",
    "sup", "table", "tbody", "td", "template", "textarea", "tfoot", "th", "thead", "time", "title", "tr", "track", "u",
    "ul", "var", "video", "wbr", "svg", "path", "circle", "rect", "g",
];

const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr", "param"];

const INLINE: &[&str] = &[
    "a", "abbr", "b", "bdi", "bdo", "br", "button", "cite", "code", "data", "del", "dfn", "em", "i", "img", "input", "ins",
    "kbd", "label", "mark", "q", "s", "samp", "select", "small", "span", "strong", "sub", "sup", "textarea", "time", "u",
    "var", "wbr",
];

const LOREM: &[&str] = &[
    "lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipiscing", "elit", "sed", "do", "eiusmod", "tempor",
    "incididunt", "ut", "labore", "et", "dolore", "magna", "aliqua", "enim", "ad", "minim", "veniam", "quis", "nostrud",
    "exercitation", "ullamco", "laboris", "nisi", "aliquip", "ex", "ea", "commodo", "consequat", "duis", "aute", "irure",
    "in", "reprehenderit", "voluptate", "velit", "esse", "cillum", "fugiat", "nulla", "pariatur",
];

const HTML5: &str = "<!DOCTYPE html>\n<html lang=\"${1:en}\">\n<head>\n\t<meta charset=\"UTF-8\">\n\t<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n\t<title>${2:Document}</title>\n</head>\n<body>\n\t$0\n</body>\n</html>";

#[derive(Debug, Clone, Default)]
struct Node {
    name: String,
    id: String,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>)>,
    text: Option<String>,
    children: Vec<Node>,
    repeat: usize,
    /// `( … )`: its children are the group's content.
    group: bool,
}

struct Parser {
    c: Vec<char>,
    i: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    fn eat(&mut self, ch: char) -> bool {
        if self.peek() == Some(ch) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    /// Siblings until the end, `)` or `^` (returned: how many levels to climb).
    fn seq(&mut self) -> Option<(Vec<Node>, usize)> {
        let mut list = Vec::new();
        loop {
            list.push(self.term()?);
            match self.peek() {
                Some('+') => self.i += 1,
                Some('>') => {
                    self.i += 1;
                    let (kids, ups) = self.seq()?;
                    list.last_mut()?.children.extend(kids);
                    match ups {
                        0 => return Some((list, 0)),
                        1 => {}
                        n => return Some((list, n - 1)),
                    }
                }
                Some('^') => {
                    let mut n = 0;
                    while self.eat('^') {
                        n += 1;
                    }
                    return Some((list, n));
                }
                _ => return Some((list, 0)),
            }
        }
    }

    /// Siblings on one level: climbing above it goes on with siblings.
    fn level(&mut self) -> Option<Vec<Node>> {
        let mut all = Vec::new();
        loop {
            let (list, ups) = self.seq()?;
            all.extend(list);
            if ups == 0 {
                return Some(all);
            }
        }
    }

    fn term(&mut self) -> Option<Node> {
        let mut node = if self.eat('(') {
            let kids = self.level()?;
            if !self.eat(')') {
                return None;
            }
            Node { children: kids, group: true, ..Default::default() }
        } else {
            self.element()?
        };
        node.repeat = 1;
        if self.eat('*') {
            let start = self.i;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.i += 1;
            }
            node.repeat = self.c[start..self.i].iter().collect::<String>().parse().ok().filter(|n| (1..=1000).contains(n))?;
        }
        Some(node)
    }

    fn ident(&mut self) -> String {
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '$' | '@' | '!')) {
            self.i += 1;
        }
        self.c[start..self.i].iter().collect()
    }

    fn element(&mut self) -> Option<Node> {
        let mut n = Node { name: self.ident(), ..Default::default() };
        let mut any = !n.name.is_empty();
        loop {
            match self.peek() {
                Some('#') => {
                    self.i += 1;
                    n.id = self.ident();
                }
                Some('.') => {
                    self.i += 1;
                    let c = self.ident();
                    if c.is_empty() {
                        return None;
                    }
                    n.classes.push(c);
                }
                Some('[') => {
                    self.i += 1;
                    self.attrs(&mut n)?;
                }
                Some('{') => {
                    self.i += 1;
                    let mut depth = 1;
                    let start = self.i;
                    while let Some(c) = self.peek() {
                        if c == '{' {
                            depth += 1;
                        } else if c == '}' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        self.i += 1;
                    }
                    if !self.eat('}') {
                        return None;
                    }
                    n.text = Some(self.c[start..self.i - 1].iter().collect());
                }
                _ => break,
            }
            any = true;
        }
        any.then_some(n)
    }

    fn attrs(&mut self, n: &mut Node) -> Option<()> {
        loop {
            while self.eat(' ') {}
            if self.eat(']') {
                return Some(());
            }
            let start = self.i;
            while self.peek().is_some_and(|c| !matches!(c, '=' | ' ' | ']')) {
                self.i += 1;
            }
            let key: String = self.c[start..self.i].iter().collect();
            if key.is_empty() {
                return None;
            }
            let value = if self.eat('=') {
                let quote = self.peek().filter(|c| *c == '"' || *c == '\'');
                if let Some(q) = quote {
                    self.i += 1;
                    let s = self.i;
                    while self.peek().is_some_and(|c| c != q) {
                        self.i += 1;
                    }
                    let v: String = self.c[s..self.i].iter().collect();
                    if !self.eat(q) {
                        return None;
                    }
                    Some(v)
                } else {
                    let s = self.i;
                    while self.peek().is_some_and(|c| !matches!(c, ' ' | ']')) {
                        self.i += 1;
                    }
                    Some(self.c[s..self.i].iter().collect())
                }
            } else {
                None
            };
            n.attrs.push((key, value));
        }
    }
}

/// `$` → the number of the copy (`$$` → `01` …).
fn number(s: &str, index: usize) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' {
            let mut n = 0;
            while i < chars.len() && chars[i] == '$' {
                n += 1;
                i += 1;
            }
            out.push_str(&format!("{index:0n$}"));
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Literal text in a snippet body: `$`, `}` and `\` are escaped.
fn lit(s: &str) -> String {
    s.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}")
}

fn lorem(words: usize) -> String {
    let mut s: String = (0..words).map(|i| LOREM[i % LOREM.len()]).collect::<Vec<_>>().join(" ");
    if let Some(f) = s.get_mut(0..1) {
        f.make_ascii_uppercase();
    }
    s.push('.');
    s
}

struct Out {
    mode: Mode,
    stop: usize,
}

impl Out {
    fn stop(&mut self) -> String {
        self.stop += 1;
        format!("${}", self.stop)
    }

    /// The implicit tag of `.x` inside `parent`.
    fn implicit(parent: &str) -> &'static str {
        match parent {
            "ul" | "ol" | "menu" => "li",
            "table" | "tbody" | "thead" | "tfoot" => "tr",
            "tr" => "td",
            "select" | "optgroup" | "datalist" => "option",
            p if INLINE.contains(&p) => "span",
            _ => "div",
        }
    }

    /// Expands copies (`*3`) and groups into plain elements with their number.
    fn flatten(nodes: &[Node], index: usize) -> Vec<(Node, usize)> {
        let mut out = Vec::new();
        for n in nodes {
            for k in 1..=n.repeat.max(1) {
                let i = if n.repeat > 1 { k } else { index };
                if n.group {
                    out.extend(Self::flatten(&n.children, i));
                } else {
                    out.push((n.clone(), i));
                }
            }
        }
        out
    }

    fn is_inline(name: &str) -> bool {
        INLINE.contains(&name)
    }

    /// Renders siblings; `parent` names the enclosing tag (for implicit tags).
    fn render(&mut self, nodes: &[Node], parent: &str, index: usize) -> String {
        let flat = Self::flatten(nodes, index);
        let names: Vec<String> = flat.iter().map(|(n, _)| self.name_of(n, parent)).collect();
        let inline = names.iter().all(|n| Self::is_inline(n));
        let parts: Vec<String> = flat.iter().zip(&names).map(|((n, i), name)| self.element(n, name, *i)).collect();
        parts.join(if inline { "" } else { "\n" })
    }

    fn name_of(&self, n: &Node, parent: &str) -> String {
        if n.name.is_empty() { Self::implicit(parent).to_string() } else { n.name.clone() }
    }

    fn element(&mut self, n: &Node, name: &str, index: usize) -> String {
        // input:email, link:css, script:src …
        let (tag, kind) = name.split_once(':').unwrap_or((name, ""));
        let mut attrs: Vec<(String, Option<String>)> = Vec::new();
        match (tag, kind) {
            ("input", t) if !t.is_empty() => attrs.push(("type".into(), Some(t.into()))),
            ("link", "css" | "") => {
                attrs.push(("rel".into(), Some("stylesheet".into())));
                attrs.push(("href".into(), None));
            }
            ("script", "src") => attrs.push(("src".into(), None)),
            ("meta", "vp") => {
                attrs.push(("name".into(), Some("viewport".into())));
                attrs.push(("content".into(), Some("width=device-width, initial-scale=1.0".into())));
            }
            ("meta", "utf") => attrs.push(("charset".into(), Some("UTF-8".into()))),
            ("a", _) => attrs.push(("href".into(), None)),
            ("img", _) => {
                attrs.push(("src".into(), None));
                attrs.push(("alt".into(), None));
            }
            ("input", _) => attrs.push(("type".into(), Some("text".into()))),
            ("label", _) => attrs.push(("for".into(), None)),
            ("form", _) => attrs.push(("action".into(), None)),
            _ => {}
        }
        // The abbreviation's own attributes replace the defaults.
        for (k, v) in &n.attrs {
            match attrs.iter_mut().find(|(a, _)| a == k) {
                Some(slot) => slot.1 = v.clone(),
                None => attrs.push((k.clone(), v.clone())),
            }
        }
        let jsx = self.mode == Mode::Jsx;
        let mut head = format!("<{tag}");
        if !n.id.is_empty() {
            head.push_str(&format!(" id=\"{}\"", lit(&number(&n.id, index))));
        }
        if !n.classes.is_empty() {
            let classes: Vec<String> = n.classes.iter().map(|c| lit(&number(c, index))).collect();
            head.push_str(&format!(" {}=\"{}\"", if jsx { "className" } else { "class" }, classes.join(" ")));
        }
        for (k, v) in attrs {
            let key = match (jsx, k.as_str()) {
                (true, "for") => "htmlFor".to_string(),
                (true, "class") => "className".to_string(),
                _ => k,
            };
            let value = match v {
                Some(v) => lit(&number(&v, index)),
                None => self.stop(),
            };
            head.push_str(&format!(" {key}=\"{value}\""));
        }
        if VOID.contains(&tag) {
            head.push_str(if jsx { " />" } else { ">" });
            return head;
        }
        head.push('>');
        let text = n.text.as_ref().map(|t| lit(&number(t, index)));
        let inner = if n.children.is_empty() {
            text.unwrap_or_else(|| self.stop())
        } else {
            let kids = self.render(&n.children, tag, index);
            let block = kids.contains('\n') || !Self::flatten(&n.children, index).iter().all(|(c, _)| Self::is_inline(&self.name_of(c, tag)));
            let kids = format!("{}{kids}", text.unwrap_or_default());
            if block { format!("\n\t{}\n", kids.replace('\n', "\n\t")) } else { kids }
        };
        format!("{head}{inner}</{tag}>")
    }
}

/// Expands an HTML/JSX abbreviation into a snippet body (`None`: not an abbreviation).
pub fn expand_markup(abbr: &str, mode: Mode) -> Option<String> {
    let abbr = abbr.trim();
    if abbr == "!" || abbr == "html:5" {
        return Some(HTML5.into());
    }
    if let Some(n) = abbr.strip_prefix("lorem") {
        let words = if n.is_empty() { 30 } else { n.parse().ok().filter(|n| (1..=500).contains(n))? };
        return Some(lorem(words));
    }
    let mut p = Parser { c: abbr.chars().collect(), i: 0 };
    let nodes = p.level()?;
    if p.i != p.c.len() || nodes.is_empty() {
        return None;
    }
    let mut out = Out { mode, stop: 0 };
    Some(out.render(&nodes, "", 1))
}

/// Whether an abbreviation is meant as Emmet: a known tag (or custom element / component),
/// or Emmet syntax around one. Plain words in text stay words.
pub fn looks_like_markup(abbr: &str, mode: Mode) -> bool {
    if abbr == "!" || abbr.starts_with("lorem") {
        return mode == Mode::Html || abbr.starts_with("lorem");
    }
    let first: String = abbr.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '-' | ':' | '_')).collect();
    let tag = first.split(':').next().unwrap_or("");
    let known = TAGS.contains(&tag.to_ascii_lowercase().as_str());
    let custom = tag.contains('-') || (mode == Mode::Jsx && tag.chars().next().is_some_and(char::is_uppercase));
    let syntax = abbr.chars().any(|c| matches!(c, '>' | '+' | '*' | '#' | '.' | '[' | '{' | '('));
    if tag.is_empty() {
        // `.box`, `#app`, `(…)`: Emmet only.
        return abbr.starts_with(['.', '#', '(']) && syntax;
    }
    known || (custom && (syntax || mode == Mode::Html))
}

/// CSS: `m10-20`, `w100p`, `df`, `c#333` … → declarations (`None`: unknown).
pub fn expand_css(abbr: &str) -> Option<String> {
    const KEYWORDS: &[(&str, &str)] = &[
        ("db", "display: block;"), ("dn", "display: none;"), ("di", "display: inline;"), ("dib", "display: inline-block;"),
        ("df", "display: flex;"), ("dif", "display: inline-flex;"), ("dg", "display: grid;"),
        ("posr", "position: relative;"), ("posa", "position: absolute;"), ("posf", "position: fixed;"), ("poss", "position: sticky;"),
        ("jcc", "justify-content: center;"), ("jcsb", "justify-content: space-between;"), ("jcsa", "justify-content: space-around;"),
        ("jcfs", "justify-content: flex-start;"), ("jcfe", "justify-content: flex-end;"),
        ("aic", "align-items: center;"), ("aifs", "align-items: flex-start;"), ("aife", "align-items: flex-end;"), ("ais", "align-items: stretch;"),
        ("fdc", "flex-direction: column;"), ("fdr", "flex-direction: row;"), ("fww", "flex-wrap: wrap;"), ("fx1", "flex: 1;"),
        ("tac", "text-align: center;"), ("tal", "text-align: left;"), ("tar", "text-align: right;"),
        ("tdn", "text-decoration: none;"), ("tdu", "text-decoration: underline;"), ("ttu", "text-transform: uppercase;"),
        ("fwb", "font-weight: bold;"), ("fsi", "font-style: italic;"),
        ("ovh", "overflow: hidden;"), ("ova", "overflow: auto;"), ("curp", "cursor: pointer;"),
        ("bxzb", "box-sizing: border-box;"), ("bsz", "box-sizing: border-box;"), ("bdn", "border: none;"),
        ("lsn", "list-style: none;"), ("usn", "user-select: none;"), ("pen", "pointer-events: none;"),
    ];
    if let Some((_, d)) = KEYWORDS.iter().find(|(k, _)| *k == abbr) {
        return Some((*d).into());
    }
    // property prefix, then values.
    const PROPS: &[(&str, &str, bool)] = &[
        // (abbr, property, unitless)
        ("bdrs", "border-radius", false), ("bgc", "background-color", false), ("bg", "background", false),
        ("bd", "border", false), ("maw", "max-width", false), ("mah", "max-height", false), ("miw", "min-width", false),
        ("mih", "min-height", false), ("mt", "margin-top", false), ("mr", "margin-right", false), ("mb", "margin-bottom", false),
        ("ml", "margin-left", false), ("pt", "padding-top", false), ("pr", "padding-right", false), ("pb", "padding-bottom", false),
        ("pl", "padding-left", false), ("fz", "font-size", false), ("fw", "font-weight", true), ("lh", "line-height", true),
        ("op", "opacity", true), ("zi", "z-index", true), ("z", "z-index", true), ("gap", "gap", false), ("m", "margin", false),
        ("p", "padding", false), ("w", "width", false), ("h", "height", false), ("t", "top", false), ("r", "right", false),
        ("b", "bottom", false), ("l", "left", false), ("c", "color", false),
    ];
    let (prop, unitless, rest) = PROPS.iter().find_map(|(a, p, u)| abbr.strip_prefix(a).map(|r| (*p, *u, r)))?;
    if rest.is_empty() {
        return Some(format!("{prop}: $1;"));
    }
    if let Some(color) = rest.strip_prefix('#') {
        if !color.chars().all(|c| c.is_ascii_hexdigit()) || color.is_empty() {
            return None;
        }
        return Some(format!("{prop}: #{color};"));
    }
    let values: Vec<String> = rest
        .split('-')
        .map(|v| {
            let num_end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
            let (num, unit) = v.split_at(num_end);
            if num.is_empty() {
                return match unit {
                    "a" | "auto" => Some("auto".to_string()),
                    _ => None,
                };
            }
            let unit = match unit {
                "" if unitless || num == "0" => "",
                "" => "px",
                "p" => "%",
                "e" => "em",
                "r" => "rem",
                "x" => "ex",
                "vw" | "vh" | "px" | "em" | "rem" | "fr" | "ch" | "s" | "ms" | "deg" => unit,
                _ => return None,
            };
            Some(format!("{num}{unit}"))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(format!("{prop}: {};", values.join(" ")))
}

/// The abbreviation right before the cursor in `line_before` (the line's text up to the cursor):
/// back to a space outside `[…]`/`{…}`, but not into an HTML tag (`<li>` before `a>b`).
pub fn abbreviation_before(line_before: &str) -> Option<(usize, String)> {
    let chars: Vec<char> = line_before.chars().collect();
    // A tag before the cursor bounds the abbreviation: `<p>ul>li` → `ul>li`.
    let floor = match chars.iter().rposition(|&c| c == '<') {
        Some(lt) => chars[lt..].iter().position(|&c| c == '>').map_or(chars.len(), |gt| lt + gt + 1),
        None => 0,
    };
    let mut depth = 0i32;
    let mut i = chars.len();
    while i > floor {
        let c = chars[i - 1];
        match c {
            ']' | '}' => depth += 1,
            '[' | '{' => depth -= 1,
            ' ' | '\t' if depth <= 0 => break,
            _ => {}
        }
        if depth <= 0 && !(c.is_alphanumeric() || "!#.>+^*()[]{}=$@-:_%/,'\"&".contains(c)) {
            break;
        }
        i -= 1;
    }
    // `return (div` : the bracket belongs to the code, not to a group.
    let count = |s: &[char], c: char| s.iter().filter(|&&x| x == c).count();
    while i < chars.len() && chars[i] == '(' && count(&chars[i..], '(') > count(&chars[i..], ')') {
        i += 1;
    }
    let abbr: String = chars[i..].iter().collect();
    (!abbr.is_empty() && depth == 0).then_some((i, abbr))
}

/// What `Tab` makes of the text before the cursor on its line: the char offset in the line where
/// the abbreviation starts and the snippet body (`None`: leave Tab alone).
pub fn expansion(mode: Mode, line_before: &str) -> Option<(usize, String)> {
    let (start, abbr) = abbreviation_before(line_before)?;
    let prefix: String = line_before.chars().take(start).collect();
    let prefix = prefix.trim_end();
    match mode {
        Mode::Css => {
            // Only where a declaration starts.
            if !(prefix.is_empty() || prefix.ends_with(['{', ';'])) {
                return None;
            }
            Some((start, expand_css(&abbr)?))
        }
        Mode::Html | Mode::Jsx => {
            if !looks_like_markup(&abbr, mode) {
                return None;
            }
            // In JavaScript only where an element can stand: `return (`, `=> `, `&&`, after a tag …
            let jsx_place = prefix.is_empty()
                || prefix.ends_with(['(', '>', '?', ':', '{'])
                || prefix.ends_with("&&")
                || prefix.ends_with("||")
                || prefix.ends_with("return");
            if mode == Mode::Jsx && !jsx_place {
                return None;
            }
            Some((start, expand_markup(&abbr, mode)?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(a: &str) -> String {
        expand_markup(a, Mode::Html).unwrap_or_else(|| panic!("{a}"))
    }

    #[test]
    fn markup() {
        assert_eq!(html("div"), "<div>$1</div>");
        assert_eq!(html("div#app.card.big"), "<div id=\"app\" class=\"card big\">$1</div>");
        assert_eq!(html("ul>li*3"), "<ul>\n\t<li>$1</li>\n\t<li>$2</li>\n\t<li>$3</li>\n</ul>");
        assert_eq!(html("ul>.item$*2"), "<ul>\n\t<li class=\"item1\">$1</li>\n\t<li class=\"item2\">$2</li>\n</ul>");
        assert_eq!(html("h1{Hi}+p"), "<h1>Hi</h1>\n<p>$1</p>");
        assert_eq!(html("a"), "<a href=\"$1\">$2</a>");
        assert_eq!(html("a[href=#]{Home}"), "<a href=\"#\">Home</a>");
        assert_eq!(html("img"), "<img src=\"$1\" alt=\"$2\">");
        assert_eq!(html("input:email"), "<input type=\"email\">");
        assert_eq!(html("p>span+b"), "<p><span>$1</span><b>$2</b></p>");
        assert_eq!(html("div>p^span"), "<div>\n\t<p>$1</p>\n</div>\n<span>$2</span>");
        assert_eq!(html("(header>nav)+main"), "<header>\n\t<nav>$1</nav>\n</header>\n<main>$2</main>");
        assert_eq!(html("table>tr*2>td*2").matches("<td>").count(), 4);
        assert_eq!(html("button[type=\"submit\" disabled]"), "<button type=\"submit\" disabled=\"$1\">$2</button>");
        assert_eq!(html("li{Item $}*2"), "<li>Item 1</li>\n<li>Item 2</li>");
        assert_eq!(html("p{a\\b}"), "<p>a\\\\b</p>");
        assert!(html("!").starts_with("<!DOCTYPE html>"));
        assert_eq!(html("lorem4"), "Lorem ipsum dolor sit.");
        assert_eq!(expand_markup("label.x+input", Mode::Jsx).unwrap(), "<label className=\"x\" htmlFor=\"$1\">$2</label><input type=\"text\" />");
        assert!(expand_markup("div>", Mode::Html).is_none());
        assert!(expand_markup("a[b", Mode::Html).is_none());
    }

    #[test]
    fn markup_only_where_meant() {
        assert!(looks_like_markup("ul>li*3", Mode::Html));
        assert!(looks_like_markup(".card", Mode::Jsx));
        assert!(looks_like_markup("my-element", Mode::Html));
        assert!(looks_like_markup("Button.primary", Mode::Jsx));
        assert!(!looks_like_markup("hello", Mode::Html));
        assert!(!looks_like_markup("console.log", Mode::Jsx));
        assert!(!looks_like_markup("items", Mode::Jsx));
        assert!(!looks_like_markup("!", Mode::Jsx));
    }

    #[test]
    fn css() {
        assert_eq!(expand_css("m10").unwrap(), "margin: 10px;");
        assert_eq!(expand_css("m10-20").unwrap(), "margin: 10px 20px;");
        assert_eq!(expand_css("p0-a").unwrap(), "padding: 0 auto;");
        assert_eq!(expand_css("w100p").unwrap(), "width: 100%;");
        assert_eq!(expand_css("fz1.5r").unwrap(), "font-size: 1.5rem;");
        assert_eq!(expand_css("lh1.4").unwrap(), "line-height: 1.4;");
        assert_eq!(expand_css("c#333").unwrap(), "color: #333;");
        assert_eq!(expand_css("bgc#fff").unwrap(), "background-color: #fff;");
        assert_eq!(expand_css("df").unwrap(), "display: flex;");
        assert_eq!(expand_css("bdrs4").unwrap(), "border-radius: 4px;");
        assert_eq!(expand_css("w").unwrap(), "width: $1;");
        assert!(expand_css("color").is_none());
        assert!(expand_css("m10q").is_none());
    }

    #[test]
    fn abbreviation_is_found_before_the_cursor() {
        assert_eq!(abbreviation_before("    ul>li*3").unwrap(), (4, "ul>li*3".into()));
        assert_eq!(abbreviation_before("<p>ul>li").unwrap(), (3, "ul>li".into()));
        assert_eq!(abbreviation_before("x a[title=\"two words\"]").unwrap().1, "a[title=\"two words\"]");
        assert_eq!(abbreviation_before("return (div.box{a b}").unwrap().1, "div.box{a b}");
        assert!(abbreviation_before("").is_none());
    }

    #[test]
    fn tab_expands_only_in_the_right_place() {
        assert_eq!(expansion(Mode::Css, "  m10").unwrap(), (2, "margin: 10px;".into()));
        assert!(expansion(Mode::Css, "  color: m10").is_none());
        assert_eq!(expansion(Mode::Jsx, "  return (div.app").unwrap().0, 10);
        assert!(expansion(Mode::Jsx, "  const x = b.length").is_none());
        assert!(expansion(Mode::Html, "  <p>hello").is_none());
        assert_eq!(expansion(Mode::Html, "<body>ul>li*2").unwrap().0, 6);
    }
}
