//! Formatters and linters that run as programs next to the language servers:
//! - **Format:** Prettier (web languages, when the project has it), Ruff or Black (Python).
//!   Other languages are formatted by their language server.
//! - **Lint:** Ruff (Python) and ESLint (JavaScript/TypeScript, when the project has it). Their
//!   findings join the language server's errors: squiggles, hover and the Problems panel.
//!
//! Both read the editor's text on stdin (unsaved changes count) and run in the background.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use wyven_lsp::{json, Value};

use crate::lsp::Diagnostic;

/// A program and its arguments; the text goes in on stdin.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: &'static str,
    pub program: PathBuf,
    pub args: Vec<String>,
}

fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// The folders from the file's up to the drive root.
fn ancestors(path: &Path) -> impl Iterator<Item = &Path> {
    path.ancestors().skip(1)
}

/// An npm package's command in the nearest `node_modules` above the file, run with node.
/// A package's program from the nearest `node_modules` above `path`: Node and its script.
pub fn local_npm_bin(path: &Path, package: &str, bin: &str) -> Option<(PathBuf, Vec<String>)> {
    local_npm(path, package, bin)
}

fn local_npm(path: &Path, package: &str, bin: &str) -> Option<(PathBuf, Vec<String>)> {
    for dir in ancestors(path) {
        let pkg = dir.join("node_modules").join(package);
        let Ok(text) = std::fs::read_to_string(pkg.join("package.json")) else { continue };
        let v: Value = serde_json::from_str(&text).ok()?;
        let rel = match &v["bin"] {
            Value::String(s) => s.clone(),
            Value::Object(o) => o.get(bin).or_else(|| o.values().next())?.as_str()?.to_string(),
            _ => return None,
        };
        let script = pkg.join(rel);
        let node = crate::servers::node()?;
        return script.is_file().then(|| (node, vec![script.display().to_string()]));
    }
    None
}

/// A Python tool: the project's virtual environment first, then PATH and the usual folders.
fn python_tool(path: &Path, name: &str) -> Option<PathBuf> {
    for dir in ancestors(path) {
        for venv in [".venv", "venv", "env"] {
            let bin = if cfg!(windows) { dir.join(venv).join("Scripts").join(format!("{name}.exe")) } else { dir.join(venv).join("bin").join(name) };
            if bin.is_file() {
                return Some(bin);
            }
        }
    }
    crate::servers::find_exe(name)
}

/// Prettier's config files: with one, a global Prettier is used too.
fn has_prettier_config(path: &Path) -> bool {
    const FILES: &[&str] = &[".prettierrc", ".prettierrc.json", ".prettierrc.yaml", ".prettierrc.yml", ".prettierrc.js", ".prettierrc.cjs", ".prettierrc.mjs", ".prettierrc.toml", "prettier.config.js", "prettier.config.cjs", "prettier.config.mjs"];
    ancestors(path).any(|d| {
        FILES.iter().any(|f| d.join(f).is_file())
            || std::fs::read_to_string(d.join("package.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).is_some_and(|v| !v["prettier"].is_null())
    })
}

const PRETTIER_EXTS: &[&str] = &["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx", "css", "scss", "less", "html", "htm", "vue", "json", "jsonc", "yml", "yaml", "md", "markdown", "graphql"];

/// The program that formats this file, if one is installed (else the language server does it).
pub fn formatter(path: &Path) -> Option<Tool> {
    let ext = ext_of(path);
    let file = path.display().to_string();
    if PRETTIER_EXTS.contains(&ext.as_str()) {
        let found = local_npm(path, "prettier", "prettier")
            .or_else(|| has_prettier_config(path).then(|| crate::servers::find_exe("prettier").map(|p| (p, Vec::new()))).flatten());
        if let Some((program, mut args)) = found {
            args.extend(["--stdin-filepath".into(), file]);
            return Some(Tool { name: "Prettier", program, args });
        }
        return None;
    }
    if matches!(ext.as_str(), "py" | "pyw" | "pyi") {
        if let Some(ruff) = python_tool(path, "ruff") {
            return Some(Tool { name: "Ruff", program: ruff, args: vec!["format".into(), "--stdin-filename".into(), file, "-".into()] });
        }
        if let Some(black) = python_tool(path, "black") {
            return Some(Tool { name: "Black", program: black, args: vec!["-q".into(), "--stdin-filename".into(), file, "-".into()] });
        }
    }
    None
}

/// The linter for this file, if one is installed (ESLint only when the project has it).
pub fn linter(path: &Path) -> Option<Tool> {
    let ext = ext_of(path);
    let file = path.display().to_string();
    if matches!(ext.as_str(), "py" | "pyw" | "pyi") {
        let ruff = python_tool(path, "ruff")?;
        return Some(Tool { name: "Ruff", program: ruff, args: vec!["check".into(), "--output-format=json".into(), "--stdin-filename".into(), file, "-".into()] });
    }
    if matches!(ext.as_str(), "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "vue") {
        let (program, mut args) = local_npm(path, "eslint", "eslint")?;
        args.extend(["--stdin".into(), "--stdin-filename".into(), file, "--format".into(), "json".into()]);
        return Some(Tool { name: "ESLint", program, args });
    }
    None
}

/// Runs a tool with `input` on stdin; its stdout, or its error.
pub fn run(tool: &Tool, input: &str, dir: &Path) -> Result<(Option<i32>, String, String), String> {
    let mut cmd = Command::new(&tool.program);
    cmd.args(&tool.args).current_dir(dir).env("NO_COLOR", "1").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("{} does not start: {e}", tool.name))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let text = input.to_string();
    // Written from another thread: a big file would fill the pipe while nobody reads stdout.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(text.as_bytes());
    });
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let _ = writer.join();
    Ok((out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned()))
}

/// The formatted text, or why there is none.
pub fn format_text(tool: &Tool, input: &str, dir: &Path) -> Result<String, String> {
    let (code, out, err) = run(tool, input, dir)?;
    if code != Some(0) {
        let first = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("failed");
        return Err(format!("{}: {first}", tool.name));
    }
    // Same line endings as the editor.
    Ok(out.replace("\r\n", "\n"))
}

fn diag(line: u64, col: u64, end_line: u64, end_col: u64, severity: u8, message: String, code: String) -> Diagnostic {
    let start = json!({ "line": line, "character": col });
    let end = json!({ "line": end_line, "character": end_col });
    let raw = json!({ "range": { "start": start, "end": end }, "message": message, "severity": severity, "code": code });
    Diagnostic { start, end, severity, message, code, raw }
}

/// Ruff's JSON (`ruff check --output-format=json`): 1-based rows and columns.
pub fn parse_ruff(out: &str) -> Vec<Diagnostic> {
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(out) else { return Vec::new() };
    list.iter()
        .filter_map(|d| {
            let n = |v: &Value| v.as_u64().unwrap_or(1).saturating_sub(1);
            let (s, e) = (&d["location"], &d["end_location"]);
            let code = d["code"].as_str().unwrap_or("").to_string();
            // Syntax errors have no code: they are errors, rule findings are warnings.
            let severity = if code.is_empty() { 1 } else { 2 };
            Some(diag(n(&s["row"]), n(&s["column"]), n(&e["row"]), n(&e["column"]), severity, d["message"].as_str()?.to_string(), code))
        })
        .collect()
}

/// ESLint's JSON (`--format json`): severity 2 error, 1 warning; 1-based lines and columns.
pub fn parse_eslint(out: &str) -> Vec<Diagnostic> {
    let Ok(Value::Array(files)) = serde_json::from_str::<Value>(out) else { return Vec::new() };
    files
        .iter()
        .flat_map(|f| f["messages"].as_array().cloned().unwrap_or_default())
        .filter_map(|m| {
            let n = |v: &Value| v.as_u64().unwrap_or(1).saturating_sub(1);
            let (line, col) = (n(&m["line"]), n(&m["column"]));
            let end_line = if m["endLine"].is_null() { line } else { n(&m["endLine"]) };
            let end_col = if m["endColumn"].is_null() { col + 1 } else { n(&m["endColumn"]) };
            let severity = if m["severity"].as_u64() == Some(2) { 1 } else { 2 };
            Some(diag(line, col, end_line, end_col, severity, m["message"].as_str()?.to_string(), m["ruleId"].as_str().unwrap_or("").to_string()))
        })
        .collect()
}

/// What a background run reports.
pub enum ToolMsg {
    /// Formatted text for a file at a document version (`then_save`: save afterwards).
    Formatted { path: PathBuf, version: u64, result: Result<String, String>, then_save: bool, tool: &'static str },
    /// Lint findings for a file.
    Linted { path: PathBuf, diagnostics: Vec<Diagnostic> },
}

/// Runs formatters and linters in the background and keeps the lint findings per file.
pub struct Tools {
    tx: Sender<ToolMsg>,
    rx: Receiver<ToolMsg>,
    /// Lint findings per file (shown with the language server's own).
    pub lint: HashMap<PathBuf, Vec<Diagnostic>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for Tools {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx, lint: HashMap::new(), wake: None }
    }
}

impl Tools {
    pub fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.wake = Some(wake);
    }

    /// Formats `text` in the background; `false`: no program formats this file.
    pub fn format(&self, path: &Path, text: String, version: u64, then_save: bool) -> bool {
        let Some(tool) = formatter(path) else { return false };
        let (tx, wake, path) = (self.tx.clone(), self.wake.clone(), path.to_path_buf());
        std::thread::spawn(move || {
            let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
            let result = format_text(&tool, &text, &dir);
            let _ = tx.send(ToolMsg::Formatted { path, version, result, then_save, tool: tool.name });
            if let Some(w) = wake {
                w();
            }
        });
        true
    }

    /// Lints `text` in the background (nothing happens without a linter).
    pub fn lint(&self, path: &Path, text: String) {
        let Some(tool) = linter(path) else { return };
        let (tx, wake, path) = (self.tx.clone(), self.wake.clone(), path.to_path_buf());
        std::thread::spawn(move || {
            let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
            let diagnostics = match run(&tool, &text, &dir) {
                Ok((_, out, _)) if tool.name == "ESLint" => parse_eslint(&out),
                Ok((_, out, _)) => parse_ruff(&out),
                Err(e) => {
                    log::warn!("{e}");
                    return;
                }
            };
            let _ = tx.send(ToolMsg::Linted { path, diagnostics });
            if let Some(w) = wake {
                w();
            }
        });
    }

    pub fn poll(&mut self) -> Vec<ToolMsg> {
        self.rx.try_iter().collect()
    }
}

/// The smallest single change that turns `old` into `new`: (start char, end char, new text).
pub fn minimal_change(old: &str, new: &str) -> Option<(usize, usize, String)> {
    if old == new {
        return None;
    }
    let a: Vec<char> = old.chars().collect();
    let b: Vec<char> = new.chars().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let max_suffix = a.len().min(b.len()) - prefix;
    let suffix = a.iter().rev().zip(b.iter().rev()).take(max_suffix).take_while(|(x, y)| x == y).count();
    Some((prefix, a.len() - suffix, b[prefix..b.len() - suffix].iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruff_and_eslint_output_become_diagnostics() {
        let ruff = r#"[{"code":"F401","message":"`os` imported but unused","location":{"row":1,"column":8},"end_location":{"row":1,"column":10}},
                       {"code":null,"message":"SyntaxError: Expected ')'","location":{"row":3,"column":1},"end_location":{"row":3,"column":2}}]"#;
        let d = parse_ruff(ruff);
        assert_eq!(d.len(), 2);
        assert_eq!((d[0].start["line"].as_u64(), d[0].start["character"].as_u64(), d[0].severity), (Some(0), Some(7), 2));
        assert_eq!(d[0].code, "F401");
        assert_eq!(d[1].severity, 1);
        let eslint = r#"[{"filePath":"a.js","messages":[{"ruleId":"no-unused-vars","severity":2,"message":"'x' is assigned a value but never used.","line":2,"column":7,"endLine":2,"endColumn":8},{"ruleId":"semi","severity":1,"message":"Missing semicolon.","line":3,"column":4}]}]"#;
        let e = parse_eslint(eslint);
        assert_eq!(e.len(), 2);
        assert_eq!((e[0].severity, e[0].start["line"].as_u64(), e[0].end["character"].as_u64()), (1, Some(1), Some(7)));
        assert_eq!((e[1].severity, e[1].end["character"].as_u64()), (2, Some(4)));
        assert!(parse_ruff("not json").is_empty());
    }

    #[test]
    fn minimal_change_keeps_the_same_ends() {
        assert_eq!(minimal_change("abc", "abc"), None);
        assert_eq!(minimal_change("let x=1;\nfoo()\n", "let x = 1;\nfoo()\n"), Some((5, 6, " = ".into())));
        assert_eq!(minimal_change("aaa", "aaaa"), Some((3, 3, "a".into())));
        assert_eq!(minimal_change("aaaa", "aa"), Some((2, 4, String::new())));
    }

    #[test]
    fn prettier_only_for_projects_that_have_it() {
        let base = std::env::temp_dir().join(format!("wyven-tools-{}", std::process::id()));
        std::fs::create_dir_all(base.join("src")).unwrap();
        let file = base.join("src").join("a.ts");
        assert!(formatter(&file).is_none_or(|t| t.name != "Prettier"));
        let pkg = base.join("node_modules").join("prettier");
        std::fs::create_dir_all(pkg.join("bin")).unwrap();
        std::fs::write(pkg.join("package.json"), r#"{"bin":"./bin/prettier.cjs"}"#).unwrap();
        std::fs::write(pkg.join("bin").join("prettier.cjs"), "").unwrap();
        if crate::servers::node().is_some() {
            let t = formatter(&file).unwrap();
            assert_eq!(t.name, "Prettier");
            assert!(t.args[0].ends_with("prettier.cjs") && t.args.contains(&"--stdin-filepath".to_string()));
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// With Ruff installed and `WYVEN_WEB_PROJECT` pointing at a folder with Prettier and ESLint
    /// in its node_modules: `cargo test -p wyven-app real_tools -- --ignored --nocapture`
    #[test]
    #[ignore = "needs ruff, and prettier + eslint in a project"]
    fn real_tools_format_and_lint() {
        let dir = std::env::temp_dir().join(format!("wyven-real-tools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let py = dir.join("a.py");
        let ruff = formatter(&py).expect("ruff or black");
        let out = format_text(&ruff, "x=[1,2 ,3]\ndef f( a ):\n  return a\n", &dir).unwrap();
        println!("{} → {out:?}", ruff.name);
        assert!(out.starts_with("x = [1, 2, 3]"));
        let lint = linter(&py).expect("ruff");
        let (_, out, _) = run(&lint, "import os\nprint(undefined)\n", &dir).unwrap();
        let d = parse_ruff(&out);
        println!("Ruff lint: {:?}", d.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
        assert!(d.iter().any(|d| d.code == "F401") && d.iter().any(|d| d.code == "F821"));
        let _ = std::fs::remove_dir_all(&dir);

        let web = PathBuf::from(std::env::var("WYVEN_WEB_PROJECT").expect("WYVEN_WEB_PROJECT"));
        let js = web.join("src").join("app.js");
        let prettier = formatter(&js).expect("prettier");
        let out = format_text(&prettier, "const a = {b:1,c:'x'}\nfunction f( ){return a}\n", &web).unwrap();
        println!("Prettier → {out:?}");
        assert!(out.contains("const a = { b: 1, c: \"x\" };"));
        let eslint = linter(&js).expect("eslint");
        let (_, out, err) = run(&eslint, "const unused = 1;\nfoo();\n", &web).unwrap();
        let d = parse_eslint(&out);
        println!("ESLint: {:?} {err}", d.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
        assert!(d.iter().any(|d| d.code == "no-unused-vars") && d.iter().any(|d| d.code == "no-undef"));
    }
}
