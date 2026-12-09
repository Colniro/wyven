//! The test explorer's engine: finds tests by reading the source files (so file and line are
//! known at once, without a build) and runs them with the project's own runner, reading each
//! test's result from its output.
//!
//! | Language   | Found by                               | Run with                       |
//! |------------|----------------------------------------|--------------------------------|
//! | Rust       | `#[test]` (also `#[tokio::test]` …)    | `cargo test -- --exact …`      |
//! | Python     | `def test_*`, `class Test*`            | `python -m pytest -v`          |
//! | JavaScript | `test(…)`, `it(…)` in `describe(…)`    | Jest (`--json`), Vitest (json) |
//! | Go         | `func TestXxx(t *testing.T)`           | `go test -v -run …`            |
//! | C#         | `[Fact]`, `[Theory]`, `[Test]`, `[TestMethod]` | `dotnet test --filter …` |

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use regex::Regex;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Framework {
    Cargo,
    Pytest,
    Jest,
    Vitest,
    Go,
    Dotnet,
}

impl Framework {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cargo => "cargo test",
            Self::Pytest => "pytest",
            Self::Jest => "Jest",
            Self::Vitest => "Vitest",
            Self::Go => "go test",
            Self::Dotnet => "dotnet test",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Not run yet.
    Unknown,
    Running,
    Passed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TestItem {
    /// What the runner calls it (`a::tests::adds`, `tests/test_a.py::test_x`, `Ns.Class.Method`,
    /// `describe test` …).
    pub id: String,
    /// The short name shown in the list.
    pub label: String,
    pub file: PathBuf,
    /// 0-based.
    pub line: usize,
    pub framework: Framework,
    /// Where the runner is started (crate, module, project folder or .csproj).
    pub project: PathBuf,
    /// Tests of the same group run in one go: Rust target, Go package …
    pub group: String,
    pub status: Status,
    /// Why it failed (first lines).
    pub message: String,
}

/// A test found in a file, before the project is known.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub id: String,
    pub label: String,
    pub line: usize,
}

// ---------------------------------------------------------------- discovery

const SKIP_DIRS: &[&str] = &[
    "target", "node_modules", ".git", "bin", "obj", ".venv", "venv", "env", "dist", "build", "out", "__pycache__", ".next",
    ".svelte-kit", "coverage", ".idea", ".vs", ".vscode", "vendor",
];

/// The kind of tests a file can hold, by its name.
pub fn file_framework_hint(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some("rust"),
        "py" if name.starts_with("test_") || name.ends_with("_test.py") => Some("python"),
        "go" if name.ends_with("_test.go") => Some("go"),
        "cs" => Some("csharp"),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"
            if name.contains(".test.") || name.contains(".spec.") || path.components().any(|c| c.as_os_str() == "__tests__") =>
        {
            Some("js")
        }
        _ => None,
    }
}

/// Removes a `//` comment and the contents of strings from one line (to count braces).
fn code_only(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' {
                    chars.next();
                } else if c == q {
                    quote = None;
                    out.push(c);
                }
            }
            None => match c {
                '/' if chars.peek() == Some(&'/') => break,
                '"' | '`' => {
                    quote = Some(c);
                    out.push(c);
                }
                // A char literal like '{' (Rust/C#) or a JS string.
                '\'' => {
                    quote = Some(c);
                    out.push(c);
                }
                c => out.push(c),
            },
        }
    }
    out
}

fn depth_change(line: &str) -> i32 {
    let code = code_only(line);
    code.matches('{').count() as i32 - code.matches('}').count() as i32
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

/// Rust: `#[test]` functions with their module path inside the file (`tests::adds`).
pub fn find_rust(text: &str) -> Vec<Found> {
    static P: std::sync::OnceLock<[Regex; 3]> = std::sync::OnceLock::new();
    let [attr, func, module] = P.get_or_init(|| {
        [
            re(r"^\s*#\[(?:[\w:]+::)?test(?:\]|\()"),
            re(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+(\w+)"),
            re(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*\{"),
        ]
    });
    let mut out = Vec::new();
    let mut mods: Vec<(String, i32)> = Vec::new();
    let mut depth = 0;
    let mut pending = false;
    for (i, line) in text.lines().enumerate() {
        if attr.is_match(line) {
            pending = true;
        } else if pending && let Some(c) = func.captures(line) {
            let name = c[1].to_string();
            let mut path: Vec<&str> = mods.iter().map(|(m, _)| m.as_str()).collect();
            path.push(&name);
            out.push(Found { id: path.join("::"), label: name.clone(), line: i });
            pending = false;
        } else if pending && !line.trim_start().starts_with("#[") && !line.trim().is_empty() && !line.trim_start().starts_with("//") {
            pending = false;
        }
        if let Some(c) = module.captures(line) {
            mods.push((c[1].to_string(), depth));
        }
        depth += depth_change(line);
        while mods.last().is_some_and(|(_, d)| depth <= *d) {
            mods.pop();
        }
    }
    out
}

/// Python (pytest): `test_*` functions and `test_*` methods of `Test*` classes; ids are
/// relative to the project (`tests/test_a.py::TestX::test_y`).
pub fn find_python(text: &str, rel: &str) -> Vec<Found> {
    static P: std::sync::OnceLock<[Regex; 2]> = std::sync::OnceLock::new();
    let [func, class] = P.get_or_init(|| [re(r"^(\s*)(?:async\s+)?def\s+(test\w*)\s*\("), re(r"^class\s+(Test\w*)\s*[:(]")]);
    let mut out = Vec::new();
    let mut class_name: Option<String> = None;
    for (i, line) in text.lines().enumerate() {
        if let Some(c) = class.captures(line) {
            class_name = Some(c[1].to_string());
            continue;
        }
        if !line.trim().is_empty() && !line.starts_with([' ', '\t', '#', ')', '@']) {
            class_name = None;
        }
        if let Some(c) = func.captures(line) {
            let name = c[2].to_string();
            match (c[1].is_empty(), &class_name) {
                (true, _) => out.push(Found { id: format!("{rel}::{name}"), label: name, line: i }),
                (false, Some(cls)) => out.push(Found { id: format!("{rel}::{cls}::{name}"), label: format!("{cls}.{name}"), line: i }),
                _ => {}
            }
        }
    }
    out
}

/// Go: `func TestXxx(t *testing.T)`.
pub fn find_go(text: &str) -> Vec<Found> {
    static P: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let p = P.get_or_init(|| re(r"^func\s+(Test\w*)\s*\(\s*\w+\s+\*testing\.T\s*\)"));
    text.lines()
        .enumerate()
        .filter_map(|(i, l)| p.captures(l).map(|c| Found { id: c[1].to_string(), label: c[1].to_string(), line: i }))
        .collect()
}

/// JavaScript/TypeScript (Jest, Vitest): `test`/`it` inside `describe`; the id is the full name
/// the runner reports (`describe title`).
pub fn find_js(text: &str) -> Vec<Found> {
    static P: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let p = P.get_or_init(|| {
        re(r#"\b(describe|test|it)(?:\.(?:only|skip|concurrent|todo|fails))*\s*\(\s*(?:'((?:\\.|[^'\\])*)'|"((?:\\.|[^"\\])*)"|`((?:\\.|[^`\\])*)`)"#)
    });
    let mut out = Vec::new();
    let mut stack: Vec<(String, i32)> = Vec::new();
    let mut depth = 0;
    for (i, line) in text.lines().enumerate() {
        for c in p.captures_iter(line) {
            let Some(raw) = c.get(2).or_else(|| c.get(3)).or_else(|| c.get(4)) else { continue };
            let title = raw.as_str().replace("\\'", "'").replace("\\\"", "\"");
            if c.get(4).is_some() && title.contains("${") {
                continue; // computed names cannot be matched
            }
            if &c[1] == "describe" {
                stack.push((title, depth));
            } else {
                let mut parts: Vec<&str> = stack.iter().map(|(s, _)| s.as_str()).collect();
                parts.push(&title);
                out.push(Found { id: parts.join(" "), label: title.clone(), line: i });
            }
        }
        depth += depth_change(line);
        while stack.last().is_some_and(|(_, d)| depth <= *d && !line.contains("describe")) {
            stack.pop();
        }
    }
    out
}

/// C#: methods with `[Fact]`, `[Theory]`, `[Test]`, `[TestCase]`, `[TestMethod]`; the id is the
/// fully qualified name (`Namespace.Class.Method`).
pub fn find_csharp(text: &str) -> Vec<Found> {
    static P: std::sync::OnceLock<[Regex; 4]> = std::sync::OnceLock::new();
    let [attr, method, class, ns] = P.get_or_init(|| {
        [
            re(r"\[\s*(?:Fact|Theory|Test|TestCase|TestCaseSource|TestMethod|DataTestMethod)\s*(?:\(|\]|,)"),
            re(r"^\s*(?:(?:public|internal|private|protected|static|async|virtual|override)\s+)*[\w<>\[\],.?]+\s+(\w+)\s*\("),
            re(r"\b(?:class|record)\s+(\w+)"),
            re(r"^\s*namespace\s+([\w.]+)"),
        ]
    });
    let mut out = Vec::new();
    let mut namespace = String::new();
    let mut classes: Vec<(String, i32)> = Vec::new();
    let mut depth = 0;
    let mut pending = false;
    for (i, line) in text.lines().enumerate() {
        let code = code_only(line);
        if let Some(c) = ns.captures(&code) {
            namespace = c[1].to_string();
        }
        if attr.is_match(&code) {
            pending = true;
            // `[Fact] public void A()` on one line.
        }
        if pending
            && let Some(c) = method.captures(code.rsplit(']').next().unwrap_or(&code))
        {
            let name = c[1].to_string();
            let class_path: Vec<&str> = classes.iter().map(|(c, _)| c.as_str()).collect();
            let mut full = String::new();
            if !namespace.is_empty() {
                full.push_str(&namespace);
                full.push('.');
            }
            full.push_str(&class_path.join("+"));
            full.push('.');
            full.push_str(&name);
            out.push(Found { id: full, label: name, line: i });
            pending = false;
        }
        if let Some(c) = class.captures(&code) {
            classes.push((c[1].to_string(), depth));
        }
        depth += depth_change(line);
        while classes.last().is_some_and(|(_, d)| depth <= *d && !class.is_match(&code)) {
            classes.pop();
        }
    }
    out
}

fn ancestors_until<'a>(start: &'a Path, stop: &'a Path) -> impl Iterator<Item = &'a Path> + 'a {
    start.ancestors().take_while(move |d| d.starts_with(stop))
}

fn rel_slash(path: &Path, base: &Path) -> String {
    path.strip_prefix(base).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// Rust: the crate folder, the target group and the module path of a source file.
fn rust_place(file: &Path, root: &Path) -> Option<(PathBuf, String, String)> {
    let krate = ancestors_until(file.parent()?, root).find(|d| d.join("Cargo.toml").is_file())?;
    let rel = file.strip_prefix(krate).ok()?;
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let stem = |s: &str| s.trim_end_matches(".rs").to_string();
    match parts.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["tests", f] => Some((krate.to_path_buf(), format!("test:{}", stem(f)), String::new())),
        ["tests", d, "main.rs"] => Some((krate.to_path_buf(), format!("test:{d}"), String::new())),
        ["src", "bin", f] => Some((krate.to_path_buf(), format!("bin:{}", stem(f)), String::new())),
        ["src", rest @ ..] => {
            let mut m: Vec<String> = rest.iter().map(|s| stem(s)).collect();
            if m.last().is_some_and(|l| l == "mod") || (m.len() == 1 && (m[0] == "lib" || m[0] == "main")) {
                m.pop();
            }
            Some((krate.to_path_buf(), "src".into(), m.join("::")))
        }
        _ => None,
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Jest or Vitest, from the nearest package.json (or the file's import).
fn js_framework(file: &Path, root: &Path, text: &str) -> Option<(Framework, PathBuf)> {
    for dir in ancestors_until(file.parent()?, root) {
        let Some(pkg) = read_json(&dir.join("package.json")) else { continue };
        let has = |name: &str| ["dependencies", "devDependencies"].iter().any(|k| pkg[k].get(name).is_some());
        if has("vitest") || text.contains("from 'vitest'") || text.contains("from \"vitest\"") {
            return Some((Framework::Vitest, dir.to_path_buf()));
        }
        if has("jest") || pkg.get("jest").is_some() {
            return Some((Framework::Jest, dir.to_path_buf()));
        }
        return None;
    }
    None
}

fn python_project(file: &Path, root: &Path) -> PathBuf {
    ancestors_until(file.parent().unwrap_or(root), root)
        .find(|d| ["pyproject.toml", "pytest.ini", "setup.cfg", "tox.ini", "setup.py"].iter().any(|f| d.join(f).is_file()))
        .unwrap_or(root)
        .to_path_buf()
}

/// The tests of one file (with their project), given its text.
pub fn discover_file(file: &Path, text: &str, root: &Path) -> Vec<TestItem> {
    let item = |f: Found, framework, project: &Path, group: String| TestItem {
        id: f.id,
        label: f.label,
        file: file.to_path_buf(),
        line: f.line,
        framework,
        project: project.to_path_buf(),
        group,
        status: Status::Unknown,
        message: String::new(),
    };
    match file_framework_hint(file) {
        Some("rust") if text.contains("test") => {
            let Some((krate, group, prefix)) = rust_place(file, root) else { return Vec::new() };
            find_rust(text)
                .into_iter()
                .map(|mut f| {
                    if !prefix.is_empty() {
                        f.id = format!("{prefix}::{}", f.id);
                    }
                    item(f, Framework::Cargo, &krate, group.clone())
                })
                .collect()
        }
        Some("python") => {
            let project = python_project(file, root);
            let rel = rel_slash(file, &project);
            find_python(text, &rel).into_iter().map(|f| item(f, Framework::Pytest, &project, rel.clone())).collect()
        }
        Some("go") => {
            let Some(module) = file.parent().and_then(|p| ancestors_until(p, root).find(|d| d.join("go.mod").is_file())) else { return Vec::new() };
            let pkg = format!("./{}", rel_slash(file.parent().unwrap_or(module), module));
            let pkg = if pkg == "./" { "./".to_string() } else { pkg };
            find_go(text).into_iter().map(|f| item(f, Framework::Go, module, pkg.clone())).collect()
        }
        Some("js") => {
            let Some((fw, project)) = js_framework(file, root, text) else { return Vec::new() };
            let rel = rel_slash(file, &project);
            find_js(text).into_iter().map(|f| item(f, fw, &project, rel.clone())).collect()
        }
        Some("csharp") if text.contains('[') => {
            let Some(csproj) = file.parent().and_then(|p| {
                ancestors_until(p, root).find_map(|d| {
                    std::fs::read_dir(d).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "csproj"))
                })
            }) else {
                return Vec::new();
            };
            find_csharp(text).into_iter().map(|f| item(f, Framework::Dotnet, &csproj, String::new())).collect()
        }
        _ => Vec::new(),
    }
}

/// All tests under `root` (blocking: call it on another thread).
pub fn discover(root: &Path) -> Vec<TestItem> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut files = 0;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                    stack.push(path);
                }
            } else if file_framework_hint(&path).is_some() {
                files += 1;
                if files > 20_000 {
                    return out;
                }
                if std::fs::metadata(&path).is_ok_and(|m| m.len() < 2_000_000)
                    && let Ok(text) = std::fs::read_to_string(&path)
                {
                    out.extend(discover_file(&path, &text, root));
                }
            }
        }
    }
    out.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
    out
}

// ---------------------------------------------------------------- results

/// One test result as the runner reported it.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The runner's name for the test.
    pub name: String,
    /// The group it ran in (Rust target), when the output says.
    pub group: Option<String>,
    /// The file (Jest/Vitest).
    pub file: Option<PathBuf>,
    pub status: Status,
    pub message: String,
}

/// Reads results line by line (all runners except Jest/Vitest, which write JSON).
#[derive(Default)]
pub struct LineParser {
    framework: Option<Framework>,
    /// cargo: the target being run; go: the test whose log follows.
    current: Option<String>,
    /// Messages collected per test.
    notes: HashMap<String, Vec<String>>,
    /// cargo: inside `---- name stdout ----`.
    capture: Option<String>,
    /// dotnet: the failed test whose message follows.
    failed: Option<String>,
}

impl LineParser {
    pub fn new(framework: Framework) -> Self {
        Self { framework: Some(framework), ..Default::default() }
    }

    /// Results this line completes.
    pub fn line(&mut self, line: &str) -> Vec<Outcome> {
        static P: std::sync::OnceLock<[Regex; 6]> = std::sync::OnceLock::new();
        let [cargo_run, cargo_test, pytest, go, dotnet, cargo_notes] = P.get_or_init(|| {
            [
                re(r"^\s*Running (?:unittests )?(\S+)"),
                re(r"^test (\S+) \.\.\. (ok|FAILED|ignored)"),
                re(r"^(\S+?::\S+?)(?:\[.*\])? (PASSED|FAILED|SKIPPED|ERROR|XFAIL|XPASS)\b"),
                re(r"^\s*--- (PASS|FAIL|SKIP): (\S+) \("),
                re(r"^\s*(Passed|Failed|Skipped)\s+(\S+?)(?:\(.*\))?\s+\[[^\]]*\]\s*$"),
                re(r"^---- (\S+) stdout ----$"),
            ]
        });
        let mut out = Vec::new();
        let one = |name: &str, group: Option<String>, status, message: String| Outcome { name: name.to_string(), group, file: None, status, message };
        match self.framework {
            Some(Framework::Cargo) => {
                if let Some(c) = cargo_run.captures(line) {
                    let target = c[1].replace('\\', "/");
                    self.current = Some(if let Some(t) = target.strip_prefix("tests/") {
                        format!("test:{}", t.trim_end_matches(".rs").trim_end_matches("/main"))
                    } else if let Some(b) = target.strip_prefix("src/bin/") {
                        format!("bin:{}", b.trim_end_matches(".rs"))
                    } else {
                        "src".into()
                    });
                } else if let Some(c) = cargo_test.captures(line) {
                    let status = match &c[2] {
                        "ok" => Status::Passed,
                        "FAILED" => Status::Failed,
                        _ => Status::Skipped,
                    };
                    out.push(one(&c[1], self.current.clone(), status, String::new()));
                } else if let Some(c) = cargo_notes.captures(line) {
                    self.capture = Some(c[1].to_string());
                } else if let Some(name) = &self.capture {
                    if line.starts_with("failures:") || line.starts_with("---- ") {
                        self.capture = None;
                    } else if !line.trim().is_empty() {
                        self.notes.entry(name.clone()).or_default().push(line.trim().to_string());
                        // Report the message as soon as the panic line is there.
                        if line.contains("panicked at") || line.starts_with("assertion") || line.trim_start().starts_with("left:") || line.trim_start().starts_with("right:") {
                            let msg = self.notes[name].join("\n");
                            out.push(one(name, self.current.clone(), Status::Failed, msg));
                        }
                    }
                }
            }
            Some(Framework::Pytest) => {
                if let Some(c) = pytest.captures(line) {
                    let status = match &c[2] {
                        "PASSED" | "XFAIL" => Status::Passed,
                        "SKIPPED" => Status::Skipped,
                        _ => Status::Failed,
                    };
                    out.push(one(&c[1], None, status, String::new()));
                } else if let Some(rest) = line.strip_prefix("FAILED ").or_else(|| line.strip_prefix("ERROR "))
                    && let Some((id, msg)) = rest.split_once(" - ")
                {
                    let id = id.split('[').next().unwrap_or(id);
                    out.push(one(id, None, Status::Failed, msg.trim().to_string()));
                }
            }
            Some(Framework::Go) => {
                if let Some(name) = line.strip_prefix("=== RUN   ") {
                    self.current = Some(name.trim().to_string());
                } else if let Some(c) = go.captures(line) {
                    let name = c[2].to_string();
                    if !name.contains('/') {
                        let status = match &c[1] {
                            "PASS" => Status::Passed,
                            "FAIL" => Status::Failed,
                            _ => Status::Skipped,
                        };
                        let msg = self.notes.remove(&name).unwrap_or_default().join("\n");
                        out.push(one(&name, None, status, msg));
                    }
                } else if line.starts_with("    ")
                    && let Some(cur) = &self.current
                {
                    let top = cur.split('/').next().unwrap_or(cur).to_string();
                    self.notes.entry(top).or_default().push(line.trim().to_string());
                }
            }
            Some(Framework::Dotnet) => {
                if let Some(c) = dotnet.captures(line) {
                    let status = match &c[1] {
                        "Passed" => Status::Passed,
                        "Failed" => Status::Failed,
                        _ => Status::Skipped,
                    };
                    self.failed = (status == Status::Failed).then(|| c[2].to_string());
                    out.push(one(&c[2], None, status, String::new()));
                } else if let Some(name) = self.failed.clone() {
                    let t = line.trim();
                    if t.starts_with("Stack Trace:") || t.starts_with("Passed ") || t.starts_with("Failed ") {
                        self.failed = None;
                        let msg = self.notes.get(&name).map(|n| n.join("\n")).unwrap_or_default();
                        if !msg.is_empty() {
                            out.push(one(&name, None, Status::Failed, msg));
                        }
                    } else if !t.is_empty() && t != "Error Message:" {
                        self.notes.entry(name).or_default().push(t.to_string());
                    }
                }
            }
            _ => {}
        }
        out
    }
}

/// Jest/Vitest JSON report.
pub fn parse_js_report(json: &Value) -> Vec<Outcome> {
    let mut out = Vec::new();
    for file in json["testResults"].as_array().into_iter().flatten() {
        let path = file["name"].as_str().map(PathBuf::from);
        for a in file["assertionResults"].as_array().into_iter().flatten() {
            let mut parts: Vec<String> = a["ancestorTitles"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
            parts.push(a["title"].as_str().unwrap_or("").to_string());
            let status = match a["status"].as_str() {
                Some("passed") => Status::Passed,
                Some("failed") => Status::Failed,
                _ => Status::Skipped,
            };
            let message = a["failureMessages"].as_array().and_then(|m| m.first()).and_then(Value::as_str).unwrap_or("");
            let message: String = strip_ansi(message).lines().take(12).collect::<Vec<_>>().join("\n");
            out.push(Outcome { name: parts.join(" "), group: None, file: path.clone(), status, message });
        }
    }
    out
}

fn strip_ansi(s: &str) -> String {
    static P: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    P.get_or_init(|| re(r"\x1b\[[0-9;]*[A-Za-z]")).replace_all(s, "").into_owned()
}

/// Whether an outcome is about `item`.
pub fn matches(item: &TestItem, o: &Outcome) -> bool {
    match item.framework {
        Framework::Cargo => item.id == o.name && o.group.as_ref().is_none_or(|g| *g == item.group || (g == "src" && item.group == "src")),
        Framework::Pytest | Framework::Go => item.id == o.name,
        Framework::Jest | Framework::Vitest => {
            item.id == o.name && o.file.as_ref().is_none_or(|f| same_file(f, &item.file))
        }
        Framework::Dotnet => {
            item.id == o.name || item.id.replace('+', ".") == o.name || (!o.name.contains('.') && item.label == o.name) || o.name.ends_with(&format!(".{}", item.label)) && item.id.ends_with(&o.name)
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().replace('\\', "/").to_lowercase();
    n(a) == n(b)
}

// ---------------------------------------------------------------- running

/// One runner call: which tests it covers and the command.
#[derive(Debug, Clone)]
pub struct Job {
    pub framework: Framework,
    pub cwd: PathBuf,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Indexes into the item list.
    pub tests: Vec<usize>,
    /// Jest/Vitest write their results here.
    pub report: Option<PathBuf>,
}

fn regex_escape(s: &str) -> String {
    regex::escape(s)
}

/// The runner calls for `selected` (indexes into `items`); `all` runs whole projects.
pub fn plan(items: &[TestItem], selected: &[usize], all: bool) -> Result<Vec<Job>, String> {
    // Group by framework + project (+ group where the runner needs it).
    let mut groups: Vec<((Framework, PathBuf, String), Vec<usize>)> = Vec::new();
    for &i in selected {
        let t = &items[i];
        let key_group = match t.framework {
            Framework::Go => t.group.clone(),
            Framework::Cargo if !all => t.group.clone(),
            _ => String::new(),
        };
        let key = (t.framework, t.project.clone(), key_group);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(i),
            None => groups.push((key, vec![i])),
        }
    }
    let mut jobs = Vec::new();
    for ((fw, project, group), tests) in groups {
        let names: Vec<&str> = tests.iter().map(|&i| items[i].id.as_str()).collect();
        let job = |program: PathBuf, args: Vec<String>, cwd: &Path| Job { framework: fw, cwd: cwd.to_path_buf(), program, args, tests: tests.clone(), report: None };
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        match fw {
            Framework::Cargo => {
                let mut args = s(&["test", "--no-fail-fast", "--color", "never"]);
                if !all {
                    if let Some(t) = group.strip_prefix("test:") {
                        args.extend(s(&["--test", t]));
                    } else if let Some(b) = group.strip_prefix("bin:") {
                        args.extend(s(&["--bin", b]));
                    }
                    args.push("--".into());
                    args.push("--exact".into());
                    args.extend(names.iter().map(|n| n.to_string()));
                }
                jobs.push(job(PathBuf::from("cargo"), args, &project));
            }
            Framework::Pytest => {
                let python = PathBuf::from(crate::tasks::python_exe(&project));
                let mut args = s(&["-m", "pytest", "-v", "-rfE", "-p", "no:cacheprovider", "--color=no"]);
                if !all {
                    args.extend(names.iter().map(|n| n.to_string()));
                }
                jobs.push(job(python, args, &project));
            }
            Framework::Go => {
                let mut args = s(&["test", "-v", "-count=1"]);
                if !all {
                    args.push("-run".into());
                    args.push(format!("^({})$", names.join("|")));
                }
                args.push(group.clone());
                jobs.push(job(PathBuf::from("go"), args, &project));
            }
            Framework::Jest | Framework::Vitest => {
                let (package, bin) = if fw == Framework::Jest { ("jest", "jest") } else { ("vitest", "vitest") };
                let (node, mut args) = crate::tools::local_npm_bin(&project.join("package.json"), package, bin)
                    .ok_or_else(|| format!("{} is not installed in {} (npm install)", fw.label(), project.display()))?;
                let report = std::env::temp_dir().join(format!("wyven-tests-{}-{}.json", std::process::id(), jobs.len()));
                let _ = std::fs::remove_file(&report);
                if fw == Framework::Jest {
                    args.extend(s(&["--json", "--ci", "--colors=false"]));
                    args.push(format!("--outputFile={}", report.display()));
                } else {
                    args.extend(s(&["run", "--reporter=json"]));
                    args.push(format!("--outputFile={}", report.display()));
                }
                if !all {
                    let mut files: Vec<String> = tests.iter().map(|&i| rel_slash(&items[i].file, &project)).collect();
                    files.sort();
                    files.dedup();
                    args.extend(files);
                    // Vitest 5 joins describe and test with " > ", Jest and older Vitest with " ".
                    let pattern = names.iter().map(|n| regex_escape(n).replace(' ', "(?: | > )")).collect::<Vec<_>>().join("|");
                    args.push("-t".into());
                    args.push(format!("^(?:{pattern})$"));
                }
                let mut j = job(node, args, &project);
                j.report = Some(report);
                jobs.push(j);
            }
            Framework::Dotnet => {
                let mut args = vec!["test".to_string(), project.display().to_string(), "-nologo".into()];
                args.extend(s(&["--logger", "console;verbosity=normal"]));
                if !all {
                    // Many tests: whole classes, to stay under the command line limit.
                    let filter = if names.len() > 40 {
                        let mut classes: Vec<String> = names.iter().map(|n| n.rsplit_once('.').map_or(n.to_string(), |(c, _)| format!("FullyQualifiedName~{}.", c.replace('+', ".")))).collect();
                        classes.sort();
                        classes.dedup();
                        classes.join("|")
                    } else {
                        names.iter().map(|n| format!("FullyQualifiedName={}", n.replace('+', "."))).collect::<Vec<_>>().join("|")
                    };
                    args.push("--filter".into());
                    args.push(filter);
                }
                let cwd = project.parent().unwrap_or(&project).to_path_buf();
                jobs.push(job(PathBuf::from("dotnet"), args, &cwd));
            }
        }
    }
    Ok(jobs)
}

pub enum RunMsg {
    /// Output of job `n`.
    Line(usize, String),
    Outcome(usize, Outcome),
    /// Job `n` finished (exit code; or why it did not start).
    JobDone(usize, Result<Option<i32>, String>),
    Finished,
}

/// Runs jobs one after another in the background.
pub struct Run {
    rx: Receiver<RunMsg>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    pub jobs: Vec<Job>,
}

impl Run {
    pub fn start(jobs: Vec<Job>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let (s, c, list) = (stop.clone(), child.clone(), jobs.clone());
        std::thread::spawn(move || {
            for (n, job) in list.iter().enumerate() {
                if s.load(Ordering::Relaxed) {
                    break;
                }
                let r = run_job(n, job, &tx, &c, &wake);
                let _ = tx.send(RunMsg::JobDone(n, r));
                wake();
            }
            let _ = tx.send(RunMsg::Finished);
            wake();
        });
        Self { rx, stop, child, jobs }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut c) = self.child.lock()
            && let Some(c) = c.as_mut()
        {
            let _ = c.kill();
        }
    }

    pub fn poll(&self) -> Vec<RunMsg> {
        self.rx.try_iter().collect()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_job(n: usize, job: &Job, tx: &Sender<RunMsg>, slot: &Arc<Mutex<Option<Child>>>, wake: &Arc<dyn Fn() + Send + Sync>) -> Result<Option<i32>, String> {
    let program = crate::servers::find_exe(&job.program.to_string_lossy()).unwrap_or_else(|| job.program.clone());
    let mut cmd = Command::new(&program);
    cmd.args(&job.args)
        .current_dir(&job.cwd)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .env("CI", "1")
        .env("DOTNET_CLI_UI_LANGUAGE", "en")
        .env("CARGO_TERM_COLOR", "never")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let _ = tx.send(RunMsg::Line(n, format!("> {} {}", program.display(), job.args.join(" "))));
    let mut child = cmd.spawn().map_err(|e| format!("{} does not start: {e}", job.program.display()))?;
    let out = child.stdout.take();
    let err = child.stderr.take();
    if let Ok(mut s) = slot.lock() {
        *s = Some(child);
    }
    // stderr on its own thread (cargo writes its progress there), stdout parsed here.
    let err_thread = err.map(|e| {
        let (tx, wake) = (tx.clone(), wake.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(e).split(b'\n').map_while(Result::ok) {
                let _ = tx.send(RunMsg::Line(n, String::from_utf8_lossy(&line).trim_end().to_string()));
                wake();
            }
        })
    });
    let mut parser = LineParser::new(job.framework);
    if let Some(out) = out {
        for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
            let line = strip_ansi(String::from_utf8_lossy(&line).trim_end());
            for o in parser.line(&line) {
                let _ = tx.send(RunMsg::Outcome(n, o));
            }
            let _ = tx.send(RunMsg::Line(n, line));
            wake();
        }
    }
    if let Some(t) = err_thread {
        let _ = t.join();
    }
    let code = slot.lock().ok().and_then(|mut s| s.take()).and_then(|mut c| c.wait().ok()).and_then(|s| s.code());
    if let Some(report) = &job.report {
        if let Some(json) = read_json(report) {
            for o in parse_js_report(&json) {
                let _ = tx.send(RunMsg::Outcome(n, o));
            }
        }
        let _ = std::fs::remove_file(report);
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_rust_tests_with_modules() {
        let src = "fn x() {}\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn adds() { let s = \"{\"; }\n    mod inner {\n        #[tokio::test]\n        async fn waits() {}\n    }\n    #[test]\n    #[ignore = \"slow\"]\n    fn slow() {}\n}\n#[test]\nfn top() {}\n";
        let f = find_rust(src);
        let ids: Vec<&str> = f.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["tests::adds", "tests::inner::waits", "tests::slow", "top"]);
        assert_eq!(f[0].line, 5);
        let root = Path::new("C:/w");
        assert_eq!(rust_place(Path::new("C:/w/src/a/mod.rs"), root), None, "needs a Cargo.toml");
    }

    #[test]
    fn finds_python_go_js_and_csharp_tests() {
        let py = "import x\n\ndef test_a():\n    pass\n\nclass TestB:\n    def test_c(self):\n        pass\n    def helper(self):\n        pass\n\ndef other():\n    def test_inner():\n        pass\n";
        let ids: Vec<String> = find_python(py, "tests/test_m.py").into_iter().map(|f| f.id).collect();
        assert_eq!(ids, ["tests/test_m.py::test_a", "tests/test_m.py::TestB::test_c"]);

        let go = "package m\n\nfunc TestAdd(t *testing.T) {\n}\nfunc helper(t *testing.T) {}\nfunc BenchmarkX(b *testing.B) {}\n";
        assert_eq!(find_go(go).iter().map(|f| (f.id.as_str(), f.line)).collect::<Vec<_>>(), [("TestAdd", 2)]);

        let js = "import { sum } from './sum';\ndescribe('sum', () => {\n  it('adds', () => {\n    expect(sum(1, 2)).toBe(3);\n  });\n  describe(\"edge\", () => {\n    test('zero', () => {});\n  });\n  test.skip(`later`, () => {});\n});\ntest('alone', () => {});\ntest(`n ${1}`, () => {});\n";
        let ids: Vec<String> = find_js(js).into_iter().map(|f| f.id).collect();
        assert_eq!(ids, ["sum adds", "sum edge zero", "sum later", "alone"]);

        let cs = "namespace App.Tests;\n\npublic class MathTests\n{\n    [Fact]\n    public void Adds() { }\n\n    [Theory]\n    [InlineData(1)]\n    public async Task Checks(int x) { }\n\n    public void Helper() { }\n}\n";
        let ids: Vec<String> = find_csharp(cs).into_iter().map(|f| f.id).collect();
        assert_eq!(ids, ["App.Tests.MathTests.Adds", "App.Tests.MathTests.Checks"]);
        let cs2 = "namespace A {\n  [TestClass]\n  public class T {\n    [TestMethod] public void One() {}\n  }\n}\n";
        assert_eq!(find_csharp(cs2)[0].id, "A.T.One");
    }

    #[test]
    fn reads_runner_output() {
        let mut p = LineParser::new(Framework::Cargo);
        assert!(p.line("     Running unittests src/lib.rs (target/debug/deps/x-1)").is_empty());
        let o = p.line("test tests::adds ... ok");
        assert_eq!((o[0].name.as_str(), o[0].status, o[0].group.as_deref()), ("tests::adds", Status::Passed, Some("src")));
        p.line("     Running tests\\api.rs (target/debug/deps/api-2)");
        assert_eq!(p.line("test fails ... FAILED")[0].group.as_deref(), Some("test:api"));
        p.line("---- fails stdout ----");
        let o = p.line("thread 'fails' panicked at tests/api.rs:3:5:");
        assert_eq!(o[0].status, Status::Failed);

        let mut p = LineParser::new(Framework::Pytest);
        let o = p.line("tests/test_a.py::TestB::test_c[1-2] FAILED                [ 50%]");
        assert_eq!((o[0].name.as_str(), o[0].status), ("tests/test_a.py::TestB::test_c", Status::Failed));
        let o = p.line("FAILED tests/test_a.py::test_x - assert 1 == 2");
        assert_eq!((o[0].name.as_str(), o[0].message.as_str()), ("tests/test_a.py::test_x", "assert 1 == 2"));

        let mut p = LineParser::new(Framework::Go);
        p.line("=== RUN   TestAdd");
        p.line("    add_test.go:9: got 4, want 5");
        let o = p.line("--- FAIL: TestAdd (0.00s)");
        assert_eq!((o[0].status, o[0].message.as_str()), (Status::Failed, "add_test.go:9: got 4, want 5"));
        assert!(p.line("    --- PASS: TestAdd/sub (0.00s)").is_empty());

        let mut p = LineParser::new(Framework::Dotnet);
        assert_eq!(p.line("  Passed App.T.Adds [3 ms]")[0].status, Status::Passed);
        assert_eq!(p.line("  Failed App.T.Checks(x: 1) [1 ms]")[0].name, "App.T.Checks");
        p.line("  Error Message:");
        p.line("   Assert.Equal() Failure");
        let o = p.line("  Stack Trace:");
        assert_eq!(o[0].message, "Assert.Equal() Failure");

        let json: Value = serde_json::from_str(r#"{"testResults":[{"name":"C:\\p\\a.test.js","assertionResults":[{"ancestorTitles":["sum"],"title":"adds","status":"failed","failureMessages":["\u001b[31mExpected 3\u001b[0m\n  at x"]}]}]}"#).unwrap();
        let o = parse_js_report(&json);
        assert_eq!((o[0].name.as_str(), o[0].status, o[0].message.as_str()), ("sum adds", Status::Failed, "Expected 3\n  at x"));
    }

    /// Wyven's own tests: `cargo test -p wyven-app -- --ignored finds_wyvens_own --nocapture`
    #[test]
    #[ignore = "reads the whole repository"]
    fn finds_wyvens_own_tests() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
        let started = std::time::Instant::now();
        let all = discover(root);
        println!("{} tests in {:.0} ms", all.len(), started.elapsed().as_secs_f32() * 1000.0);
        let me = all.iter().find(|t| t.id == "testing::tests::finds_wyvens_own_tests").expect("finds itself");
        assert_eq!(me.group, "src");
        assert!(all.len() > 150);
    }

    #[test]
    fn plans_runner_calls() {
        let item = |id: &str, fw, group: &str| TestItem {
            id: id.into(),
            label: id.rsplit([':', '.']).next().unwrap().into(),
            file: PathBuf::from("C:/p/src/lib.rs"),
            line: 0,
            framework: fw,
            project: PathBuf::from("C:/p"),
            group: group.into(),
            status: Status::Unknown,
            message: String::new(),
        };
        let items = vec![item("tests::a", Framework::Cargo, "src"), item("b", Framework::Cargo, "test:api"), item("TestX", Framework::Go, "./pkg")];
        let jobs = plan(&items, &[0, 1, 2], false).unwrap();
        assert_eq!(jobs.len(), 3);
        assert_eq!(jobs[0].args, ["test", "--no-fail-fast", "--color", "never", "--", "--exact", "tests::a"]);
        assert_eq!(jobs[1].args[4..7], ["--test", "api", "--"]);
        assert_eq!(jobs[2].args, ["test", "-v", "-count=1", "-run", "^(TestX)$", "./pkg"]);
        // Running everything: one call per crate.
        assert_eq!(plan(&items, &[0, 1], true).unwrap().len(), 1);
        let o = Outcome { name: "b".into(), group: Some("test:api".into()), file: None, status: Status::Passed, message: String::new() };
        assert!(matches(&items[1], &o) && !matches(&items[0], &o));
    }
}
