//! Tree-sitter parsing and syntax highlighting.
//!
//! - The tree is updated **incrementally** from the edits the document reports, so a keystroke
//!   re-parses only the changed part.
//! - Highlighting runs the query **only on the visible byte range**, so cost does not grow
//!   with file size.

use std::path::Path;
use std::sync::OnceLock;

use streaming_iterator::StreamingIterator;
use tree_sitter::{InputEdit, Language, Node, Parser, Point, Query, QueryCursor, Tree};
use wyven_buffer::{Rope, TextEdit};

/// Theme categories. The theme assigns a color to each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Highlight {
    Keyword,
    Type,
    Function,
    String,
    Escape,
    Comment,
    Number,
    Constant,
    Property,
    Variable,
    Parameter,
    Operator,
    Punctuation,
    Attribute,
    Namespace,
    Tag,
    Label,
    Heading,
    Link,
}

impl Highlight {
    /// Maps a capture name like `keyword.control` or `string.escape` to a category.
    fn from_capture(name: &str) -> Option<Self> {
        use Highlight::*;
        let starts = |p: &str| name == p || name.starts_with(&format!("{p}."));
        Some(if starts("comment") {
            Comment
        } else if starts("string.escape") || starts("escape") {
            Escape
        } else if starts("string") || starts("character") || starts("markup.raw")
            || starts("text.literal")
        {
            String
        } else if starts("number") || starts("float") {
            Number
        } else if starts("boolean") || starts("constant") || starts("variable.builtin") {
            Constant
        } else if starts("keyword") || starts("conditional") || starts("repeat")
            || starts("include") || starts("exception") || starts("storageclass")
            || starts("type.qualifier")
        {
            Keyword
        } else if starts("type") || starts("constructor") {
            Type
        } else if starts("function") || starts("method") {
            Function
        } else if starts("property") || starts("field") {
            Property
        } else if starts("variable.parameter") || starts("parameter") {
            Parameter
        } else if starts("variable") {
            Variable
        } else if starts("operator") {
            Operator
        } else if starts("punctuation") {
            Punctuation
        } else if starts("attribute") {
            Attribute
        } else if starts("namespace") || starts("module") {
            Namespace
        } else if starts("tag") {
            Tag
        } else if starts("label") {
            Label
        } else if starts("markup.heading") || starts("text.title") {
            Heading
        } else if starts("markup.link") || starts("text.uri") || starts("text.reference") {
            Link
        } else {
            return None;
        })
    }
}

pub struct LanguageConfig {
    pub name: &'static str,
    extensions: &'static [&'static str],
    language: Language,
    query: Query,
    styles: Vec<Option<Highlight>>,
    /// Finds definitions (classes, methods, …) for "Gehe zu Symbol".
    tags: Option<Query>,
    /// Line comment token, e.g. `//`.
    pub line_comment: Option<&'static str>,
}

struct Def {
    name: &'static str,
    extensions: &'static [&'static str],
    language: fn() -> Language,
    query: fn() -> String,
    tags: Option<fn() -> String>,
    line_comment: Option<&'static str>,
}

/// The C# grammar's own tags query only knows classes, interfaces, methods and namespaces.
const CSHARP_TAGS: &str = r#"
(namespace_declaration name: (_) @name) @definition.namespace
(file_scoped_namespace_declaration name: (_) @name) @definition.namespace
(class_declaration name: (identifier) @name) @definition.class
(struct_declaration name: (identifier) @name) @definition.struct
(record_declaration name: (identifier) @name) @definition.record
(interface_declaration name: (identifier) @name) @definition.interface
(enum_declaration name: (identifier) @name) @definition.enum
(constructor_declaration name: (identifier) @name) @definition.constructor
(method_declaration name: (identifier) @name) @definition.method
(property_declaration name: (identifier) @name) @definition.property
(field_declaration (variable_declaration (variable_declarator name: (identifier) @name))) @definition.field
"#;

/// A definition in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// Display name of the kind, e.g. "method".
    pub kind: &'static str,
    /// Byte offset of the name.
    pub byte: usize,
    pub line: usize,
    /// Last line of the whole definition (body included).
    pub end_line: usize,
}

fn line_text(rope: &Rope, line: usize) -> String {
    rope.line(line).to_string()
}

/// Fold range of one node, if it is a block.
fn fold_of(node: Node, rope: &Rope) -> Option<(usize, usize)> {
    let (sr, er) = (node.start_position().row, node.end_position().row);
    if node.kind() == "element" {
        return Some((sr, er));
    }
    // Python: an indented `block` after `def …:` / `if …:` folds from its header line.
    if node.kind() == "block" && node.child(0).is_some_and(|c| c.kind() != "{") {
        let header = node.parent().map_or(sr, |p| p.start_position().row);
        return (er > header).then_some((header, er));
    }
    let n = node.child_count();
    if n < 2 {
        return None;
    }
    let first = node.child(0)?;
    let last = node.child(n - 1)?;
    let opens = matches!(first.kind(), "{" | "[");
    let closes = matches!(last.kind(), "}" | "]");
    if !opens || !closes {
        return None;
    }
    // `{` alone on its line: the fold starts at the previous non-blank line (the signature).
    let brace_line = line_text(rope, sr);
    let mut start = sr;
    if brace_line.trim_start().starts_with(first.kind()) && brace_line.trim().len() == 1 {
        let mut l = sr;
        while l > 0 {
            l -= 1;
            if !line_text(rope, l).trim().is_empty() {
                start = l;
                break;
            }
        }
    }
    // More code after the closing brace (`} else {`, `});` is fine): keep that line visible.
    let end_line = line_text(rope, er);
    let after: String = end_line.get(node.end_position().column..).unwrap_or("").trim().into();
    let only_punct = after.chars().all(|c| matches!(c, ';' | ',' | ')' | ']' | '}'));
    let end = if only_punct { er } else { er.saturating_sub(1) };
    Some((start, end))
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "class" => "class",
        "struct" => "struct",
        "record" => "record",
        "interface" => "interface",
        "enum" => "enum",
        "method" => "method",
        "constructor" => "constructor",
        "property" => "property",
        "field" => "field",
        "function" => "function",
        "macro" => "macro",
        "impl" => "impl",
        "constant" => "constant",
        "module" | "namespace" => "namespace",
        "type" => "type",
        _ => "symbol",
    }
}

fn definitions() -> Vec<Def> {
    vec![
        Def {
            name: "C#",
            extensions: &["cs", "csx"],
            language: || tree_sitter_c_sharp::LANGUAGE.into(),
            query: || tree_sitter_c_sharp::HIGHLIGHTS_QUERY.into(),
            tags: Some(|| CSHARP_TAGS.into()),
            line_comment: Some("//"),
        },
        Def {
            name: "JavaScript",
            extensions: &["js", "mjs", "cjs", "jsx"],
            language: || tree_sitter_javascript::LANGUAGE.into(),
            query: || {
                format!(
                    "{}\n{}",
                    tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                    tree_sitter_javascript::HIGHLIGHT_QUERY
                )
            },
            tags: Some(|| tree_sitter_javascript::TAGS_QUERY.into()),
            line_comment: Some("//"),
        },
        Def {
            name: "TypeScript",
            extensions: &["ts", "mts", "cts"],
            language: || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            // The TypeScript query only adds to the JavaScript one; TS-specific rules first.
            query: || {
                format!(
                    "{}\n{}",
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                    tree_sitter_javascript::HIGHLIGHT_QUERY
                )
            },
            tags: Some(|| format!("{}
{}", tree_sitter_typescript::TAGS_QUERY, tree_sitter_javascript::TAGS_QUERY)),
            line_comment: Some("//"),
        },
        Def {
            name: "TSX",
            extensions: &["tsx"],
            language: || tree_sitter_typescript::LANGUAGE_TSX.into(),
            query: || {
                format!(
                    "{}\n{}\n{}",
                    tree_sitter_typescript::HIGHLIGHTS_QUERY,
                    tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                    tree_sitter_javascript::HIGHLIGHT_QUERY
                )
            },
            tags: Some(|| format!("{}
{}", tree_sitter_typescript::TAGS_QUERY, tree_sitter_javascript::TAGS_QUERY)),
            line_comment: Some("//"),
        },
        Def {
            name: "HTML",
            extensions: &["html", "htm", "xhtml"],
            language: || tree_sitter_html::LANGUAGE.into(),
            query: || tree_sitter_html::HIGHLIGHTS_QUERY.into(),
            tags: None,
            line_comment: None,
        },
        Def {
            name: "CSS",
            extensions: &["css"],
            language: || tree_sitter_css::LANGUAGE.into(),
            query: || tree_sitter_css::HIGHLIGHTS_QUERY.into(),
            tags: None,
            line_comment: None,
        },
        Def {
            name: "JSON",
            extensions: &["json", "jsonc", "csproj.user"],
            language: || tree_sitter_json::LANGUAGE.into(),
            query: || tree_sitter_json::HIGHLIGHTS_QUERY.into(),
            tags: None,
            line_comment: Some("//"),
        },
        Def {
            name: "Markdown",
            extensions: &["md", "markdown"],
            language: || tree_sitter_md::LANGUAGE.into(),
            query: || tree_sitter_md::HIGHLIGHT_QUERY_BLOCK.into(),
            tags: None,
            line_comment: None,
        },
        Def {
            name: "TOML",
            extensions: &["toml"],
            language: || tree_sitter_toml_ng::LANGUAGE.into(),
            query: || tree_sitter_toml_ng::HIGHLIGHTS_QUERY.into(),
            tags: None,
            line_comment: Some("#"),
        },
        Def {
            name: "Rust",
            extensions: &["rs"],
            language: || tree_sitter_rust::LANGUAGE.into(),
            query: || tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
            // impl blocks are no definitions in the grammar's query; they matter for the outline.
            tags: Some(|| format!("{}
(impl_item type: (_) @name) @definition.impl", tree_sitter_rust::TAGS_QUERY)),
            line_comment: Some("//"),
        },
        Def {
            name: "Python",
            extensions: &["py", "pyw", "pyi"],
            language: || tree_sitter_python::LANGUAGE.into(),
            query: || tree_sitter_python::HIGHLIGHTS_QUERY.into(),
            tags: Some(|| tree_sitter_python::TAGS_QUERY.into()),
            line_comment: Some("#"),
        },
        Def {
            name: "Java",
            extensions: &["java"],
            language: || tree_sitter_java::LANGUAGE.into(),
            query: || tree_sitter_java::HIGHLIGHTS_QUERY.into(),
            tags: Some(|| tree_sitter_java::TAGS_QUERY.into()),
            line_comment: Some("//"),
        },
        Def {
            name: "C",
            extensions: &["c", "h"],
            language: || tree_sitter_c::LANGUAGE.into(),
            query: || tree_sitter_c::HIGHLIGHT_QUERY.into(),
            tags: Some(|| tree_sitter_c::TAGS_QUERY.into()),
            line_comment: Some("//"),
        },
        Def {
            name: "C++",
            extensions: &["cpp", "cc", "cxx", "c++", "hpp", "hh", "hxx", "ino"],
            language: || tree_sitter_cpp::LANGUAGE.into(),
            // The C++ query only adds to the C one; C++-specific rules first.
            query: || format!("{}\n{}", tree_sitter_cpp::HIGHLIGHT_QUERY, tree_sitter_c::HIGHLIGHT_QUERY),
            tags: Some(|| tree_sitter_cpp::TAGS_QUERY.into()),
            line_comment: Some("//"),
        },
        Def {
            name: "Go",
            extensions: &["go"],
            language: || tree_sitter_go::LANGUAGE.into(),
            query: || tree_sitter_go::HIGHLIGHTS_QUERY.into(),
            tags: Some(|| tree_sitter_go::TAGS_QUERY.into()),
            line_comment: Some("//"),
        },
        Def {
            name: "PHP",
            extensions: &["php", "phtml"],
            language: || tree_sitter_php::LANGUAGE_PHP.into(),
            query: || tree_sitter_php::HIGHLIGHTS_QUERY.into(),
            tags: Some(|| tree_sitter_php::TAGS_QUERY.into()),
            line_comment: Some("//"),
        },
        Def {
            name: "Shell",
            extensions: &["sh", "bash", "zsh", "bashrc", "zshrc", "profile"],
            language: || tree_sitter_bash::LANGUAGE.into(),
            query: || tree_sitter_bash::HIGHLIGHT_QUERY.into(),
            tags: None,
            line_comment: Some("#"),
        },
        Def {
            name: "YAML",
            extensions: &["yml", "yaml"],
            language: || tree_sitter_yaml::LANGUAGE.into(),
            query: || tree_sitter_yaml::HIGHLIGHTS_QUERY.into(),
            tags: None,
            line_comment: Some("#"),
        },
    ]
}

fn registry() -> &'static [LanguageConfig] {
    static REGISTRY: OnceLock<Vec<LanguageConfig>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        definitions()
            .into_iter()
            .filter_map(|d| {
                let language = (d.language)();
                match Query::new(&language, &(d.query)()) {
                    Ok(query) => {
                        let styles = query
                            .capture_names()
                            .iter()
                            .map(|n| Highlight::from_capture(n))
                            .collect();
                        let tags = d.tags.and_then(|t| match Query::new(&language, &t()) {
                            Ok(q) => Some(q),
                            Err(e) => {
                                log::error!("tags query for {} failed: {e}", d.name);
                                None
                            }
                        });
                        Some(LanguageConfig {
                            name: d.name,
                            extensions: d.extensions,
                            language,
                            query,
                            styles,
                            tags,
                            line_comment: d.line_comment,
                        })
                    }
                    Err(e) => {
                        log::error!("highlight query for {} failed: {e}", d.name);
                        None
                    }
                }
            })
            .collect()
    })
}

/// The names of all languages with highlighting.
pub fn language_names() -> Vec<&'static str> {
    registry().iter().map(|c| c.name).collect()
}

pub fn language_by_name(name: &str) -> Option<&'static LanguageConfig> {
    registry().iter().find(|c| c.name == name)
}

/// Finds the language for a file by its extension.
pub fn language_for_path(path: &Path) -> Option<&'static LanguageConfig> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    registry().iter().find(|c| {
        c.extensions
            .iter()
            .any(|ext| name.ends_with(&format!(".{ext}")))
    })
}

/// A highlighted byte range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub highlight: Highlight,
}

pub struct Syntax {
    config: &'static LanguageConfig,
    parser: Parser,
    tree: Option<Tree>,
}

impl Syntax {
    pub fn new(config: &'static LanguageConfig, rope: &Rope) -> Self {
        let mut parser = Parser::new();
        if let Err(e) = parser.set_language(&config.language) {
            log::error!("tree-sitter language {} incompatible: {e}", config.name);
        }
        let mut syntax = Self { config, parser, tree: None };
        syntax.reparse(rope);
        syntax
    }

    pub fn config(&self) -> &'static LanguageConfig {
        self.config
    }

    fn reparse(&mut self, rope: &Rope) {
        let mut read = |byte: usize, _: Point| -> &[u8] {
            if byte >= rope.len_bytes() {
                return &[];
            }
            let (chunk, chunk_start, _, _) = rope.chunk_at_byte(byte);
            &chunk.as_bytes()[byte - chunk_start..]
        };
        self.tree = self
            .parser
            .parse_with_options(&mut read, self.tree.as_ref(), None);
    }

    /// Applies the document's edits to the old tree and re-parses incrementally.
    pub fn update(&mut self, rope: &Rope, edits: &[TextEdit]) {
        if edits.is_empty() {
            return;
        }
        if let Some(tree) = &mut self.tree {
            let p = |(row, column): (usize, usize)| Point { row, column };
            for e in edits {
                tree.edit(&InputEdit {
                    start_byte: e.start_byte,
                    old_end_byte: e.old_end_byte,
                    new_end_byte: e.new_end_byte,
                    start_position: p(e.start_point),
                    old_end_position: p(e.old_end_point),
                    new_end_position: p(e.new_end_point),
                });
            }
        }
        self.reparse(rope);
    }

    /// Foldable blocks: (line that stays visible, last line to hide), sorted by start.
    /// Brace blocks fold from the line before a lone `{` (Allman style) and hide their `}`
    /// line unless more code follows it (`} else {`). HTML elements fold as a whole.
    pub fn fold_ranges(&self, rope: &Rope) -> Vec<(usize, usize)> {
        let Some(tree) = &self.tree else { return Vec::new() };
        let mut out: Vec<(usize, usize)> = Vec::new();
        let mut cursor = tree.walk();
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            let (sr, er) = (node.start_position().row, node.end_position().row);
            // A node on one line has no multi-line children either.
            if er <= sr {
                continue;
            }
            if let Some(r) = fold_of(node, rope)
                && r.1 > r.0
            {
                out.push(r);
            }
            stack.extend(node.children(&mut cursor));
        }
        out.sort_unstable();
        // Same first line (e.g. `foo({` + `{`): keep the bigger block.
        out.dedup_by(|b, a| {
            if a.0 == b.0 {
                a.1 = a.1.max(b.1);
                true
            } else {
                false
            }
        });
        out
    }

    /// All definitions in the file, in document order.
    pub fn symbols(&self, rope: &Rope) -> Vec<Symbol> {
        let (Some(tree), Some(query)) = (&self.tree, &self.config.tags) else {
            return Vec::new();
        };
        let names = query.capture_names();
        let mut cursor = QueryCursor::new();
        let text = |node: Node| {
            rope.byte_slice(node.start_byte()..node.end_byte())
                .chunks()
                .map(str::as_bytes)
        };
        let mut matches = cursor.matches(query, tree.root_node(), text);
        let mut out: Vec<Symbol> = Vec::new();
        while let Some(m) = matches.next() {
            let mut name = None;
            let mut kind = None;
            let mut end_line = 0;
            for cap in m.captures() {
                let cap_name = names[cap.index as usize];
                if cap_name == "name" {
                    name = Some(cap.node);
                } else if let Some(k) = cap_name.strip_prefix("definition.") {
                    kind = Some(k);
                    end_line = cap.node.end_position().row;
                }
            }
            if let (Some(node), Some(kind)) = (name, kind) {
                let byte = node.start_byte();
                if out.iter().any(|s| s.byte == byte) {
                    continue;
                }
                out.push(Symbol {
                    name: rope.byte_slice(byte..node.end_byte()).to_string(),
                    kind: kind_label(kind),
                    byte,
                    line: node.start_position().row,
                    end_line: end_line.max(node.start_position().row),
                });
            }
        }
        out.sort_by_key(|s| s.byte);
        out
    }

    /// Highlight spans in `bytes` (usually the visible lines). Inner (more specific) nodes win
    /// over outer ones; for the same node the first matching pattern wins.
    pub fn highlights(&self, rope: &Rope, bytes: std::ops::Range<usize>) -> Vec<Span> {
        let Some(tree) = &self.tree else { return Vec::new() };
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(bytes.clone());
        let text = |node: Node| {
            rope.byte_slice(node.start_byte()..node.end_byte())
                .chunks()
                .map(str::as_bytes)
        };
        let mut captures = cursor.captures(&self.config.query, tree.root_node(), text);
        let mut spans: Vec<Span> = Vec::new();
        let mut last: Option<(usize, usize)> = None;
        while let Some((m, idx)) = captures.next() {
            let cap = m.captures()[*idx];
            let Some(highlight) = self.config.styles[cap.index as usize] else { continue };
            let (s, e) = (cap.node.start_byte(), cap.node.end_byte());
            if last == Some((s, e)) {
                // The first capture of a node wins, except the catch-all `(identifier)
                // @variable` (first in the C# query): a more specific one (type, method …)
                // replaces it, so `List`, class names and the like get their own color.
                if let Some(prev) = spans.last_mut()
                    && prev.highlight == Highlight::Variable
                    && highlight != Highlight::Variable
                {
                    prev.highlight = highlight;
                }
                continue;
            }
            last = Some((s, e));
            spans.push(Span { start: s.max(bytes.start), end: e.min(bytes.end), highlight });
        }
        spans
    }
}

/// Flattens nested spans into non-overlapping runs over `bytes`, later spans painting over
/// earlier ones. Returns `(start, end, highlight)` covering only highlighted parts.
pub fn flatten(spans: &[Span], bytes: std::ops::Range<usize>) -> Vec<Span> {
    let len = bytes.end.saturating_sub(bytes.start);
    let mut paint: Vec<Option<Highlight>> = vec![None; len];
    for s in spans {
        let a = s.start.saturating_sub(bytes.start).min(len);
        let b = s.end.saturating_sub(bytes.start).min(len);
        paint[a..b].fill(Some(s.highlight));
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        let h = paint[i];
        let start = i;
        while i < len && paint[i] == h {
            i += 1;
        }
        if let Some(highlight) = h {
            out.push(Span { start: bytes.start + start, end: bytes.start + i, highlight });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wyven_buffer::{Document, Movement};

    #[test]
    fn all_queries_compile() {
        let names: Vec<_> = registry().iter().map(|c| c.name).collect();
        assert_eq!(names.len(), definitions().len(), "loaded: {names:?}");
    }

    #[test]
    fn csharp_type_names_are_types_not_variables() {
        let config = language_for_path(Path::new("Program.cs")).unwrap();
        let src = "class Kitchen { void M() { List<string> names = new List<string>(); } }";
        let rope = Rope::from_str(src);
        let syntax = Syntax::new(config, &rope);
        let spans = flatten(&syntax.highlights(&rope, 0..rope.len_bytes()), 0..rope.len_bytes());
        let at = |word: &str| {
            let b = src.find(word).unwrap();
            spans.iter().find(|s| s.start <= b && b < s.end).map(|s| s.highlight)
        };
        assert_eq!(at("Kitchen"), Some(Highlight::Type));
        assert_eq!(at("List"), Some(Highlight::Type));
        assert_eq!(at("names"), Some(Highlight::Variable));
    }

    #[test]
    fn csharp_keywords_and_strings_are_highlighted() {
        let config = language_for_path(Path::new("Program.cs")).unwrap();
        let rope = Rope::from_str("class A { string s = \"hi\"; }");
        let syntax = Syntax::new(config, &rope);
        let spans = flatten(&syntax.highlights(&rope, 0..rope.len_bytes()), 0..rope.len_bytes());
        let at = |b: usize| spans.iter().find(|s| s.start <= b && b < s.end).map(|s| s.highlight);
        assert_eq!(at(0), Some(Highlight::Keyword)); // class
        assert_eq!(at(22), Some(Highlight::String)); // "hi"
    }

    #[test]
    fn tags_queries_compile_and_find_csharp_members() {
        for c in registry() {
            assert!(
                c.tags.is_some() || !["C#", "JavaScript", "TypeScript", "TSX", "Rust"].contains(&c.name),
                "tags query missing for {}",
                c.name
            );
        }
        let config = language_for_path(Path::new("A.cs")).unwrap();
        let rope = Rope::from_str(
            "namespace N;
record R(int X);
class A {
  int _f;
  public A() {}
  string P { get; set; }
  void M() {}
}
enum E { One }
",
        );
        let syntax = Syntax::new(config, &rope);
        let found: Vec<(String, &str)> =
            syntax.symbols(&rope).into_iter().map(|s| (s.name, s.kind)).collect();
        let expect = [
            ("N", "namespace"),
            ("R", "record"),
            ("A", "class"),
            ("_f", "field"),
            ("A", "constructor"),
            ("P", "property"),
            ("M", "method"),
            ("E", "enum"),
        ];
        let expect: Vec<(String, &str)> = expect.iter().map(|(n, k)| (n.to_string(), *k)).collect();
        assert_eq!(found, expect);
    }

    #[test]
    fn fold_ranges_cover_blocks_in_both_brace_styles() {
        let config = language_for_path(Path::new("a.cs")).unwrap();
        let src = "namespace N
{
    class A
    {
        void M()
        {
            if (x) {
                y();
            } else {
                z();
            }
        }
    }
}
";
        let rope = Rope::from_str(src);
        let syntax = Syntax::new(config, &rope);
        let folds = syntax.fold_ranges(&rope);
        // namespace (0..13), class (2..12), method (4..11), if-block keeps the `} else {` line,
        // else-block hides its `}` line.
        assert!(folds.contains(&(0, 13)), "{folds:?}");
        assert!(folds.contains(&(2, 12)), "{folds:?}");
        assert!(folds.contains(&(4, 11)), "{folds:?}");
        assert!(folds.contains(&(6, 7)), "{folds:?}");
        assert!(folds.contains(&(8, 10)), "{folds:?}");
    }

    #[test]
    fn incremental_update_matches_full_parse() {
        let config = language_for_path(Path::new("a.rs")).unwrap();
        let mut doc = Document::from_str("fn main() {}\n");
        let mut syntax = Syntax::new(config, doc.text());
        doc.move_cursors(Movement::DocEnd, false);
        doc.insert("// note");
        let edits = doc.take_edits();
        syntax.update(doc.text(), &edits);
        let len = doc.text().len_bytes();
        let incremental = flatten(&syntax.highlights(doc.text(), 0..len), 0..len);
        let fresh = Syntax::new(config, doc.text());
        assert_eq!(incremental, flatten(&fresh.highlights(doc.text(), 0..len), 0..len));
        assert!(incremental.iter().any(|s| s.highlight == Highlight::Comment));
    }

    #[test]
    fn new_languages_load_highlight_and_find_symbols() {
        let cases: &[(&str, &str, Option<&str>)] = &[
            ("a.py", "# hi\ndef greet(name):\n    return 'x'\n\nclass A:\n    pass\n", Some("greet")),
            ("A.java", "// hi\nclass A { void m() { String s = \"x\"; } }\n", Some("A")),
            ("a.c", "// hi\nint main(void) { char *s = \"x\"; return 0; }\n", Some("main")),
            ("a.cpp", "// hi\nclass A { };\nint main() { auto s = \"x\"; return 0; }\n", Some("main")),
            ("a.go", "// hi\npackage main\nfunc main() { s := \"x\" }\n", Some("main")),
            ("a.php", "<?php\n// hi\nfunction greet() { return 'x'; }\n", Some("greet")),
            ("a.sh", "# hi\necho \"x\"\n", None),
            ("a.yml", "# hi\nkey: 'x'\n", None),
        ];
        for (file, text, symbol) in cases {
            let config = language_for_path(Path::new(file)).unwrap_or_else(|| panic!("{file}: no language"));
            let rope = Rope::from_str(text);
            let syntax = Syntax::new(config, &rope);
            let spans = syntax.highlights(&rope, 0..rope.len_bytes());
            assert!(spans.iter().any(|s| s.highlight == Highlight::Comment), "{file}: no comment color");
            assert!(spans.iter().any(|s| s.highlight == Highlight::String), "{file}: no string color");
            if let Some(sym) = symbol {
                assert!(syntax.symbols(&rope).iter().any(|s| s.name == *sym), "{file}: symbol {sym} missing");
            }
        }
        // Python folds its indented blocks from the header line.
        let rope = Rope::from_str("def f():\n    a = 1\n    b = 2\n");
        let py = Syntax::new(language_for_path(Path::new("a.py")).unwrap(), &rope);
        assert!(py.fold_ranges(&rope).contains(&(0, 2)), "{:?}", py.fold_ranges(&rope));
    }
}
