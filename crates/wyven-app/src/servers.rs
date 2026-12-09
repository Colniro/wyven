//! Finding language servers beyond C# and the web: Python, Rust, C/C++, Go, Java, PHP, Shell and
//! YAML, plus any server the user names in `settings.toml` (`[lsp.<language>]`).
//!
//! A server is looked for on `PATH` and in the folders installers put them in but do not always
//! add to `PATH` (`~/.cargo/bin`, `~/go/bin`, LLVM, npm's global folder, Python's Scripts
//! folders), and npm-based servers also in Wyven's own server folder
//! (`%APPDATA%\Wyven\servers`), where "Language Server: Install" puts them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use crate::lsp::ServerKind;

/// A server from `settings.toml`.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomServer {
    /// Program (name on PATH or full path). Empty: Wyven's own choice.
    pub command: String,
    pub args: Vec<String>,
    /// `false` switches the language server for this language off.
    pub enabled: bool,
}

impl Default for CustomServer {
    fn default() -> Self {
        Self { command: String::new(), args: Vec::new(), enabled: true }
    }
}

static CUSTOM: RwLock<BTreeMap<String, CustomServer>> = RwLock::new(BTreeMap::new());

/// Takes the `[lsp.…]` tables of the settings (keys: language name or VS Code id, any case).
pub fn configure(servers: &BTreeMap<String, CustomServer>) {
    if let Ok(mut c) = CUSTOM.write() {
        *c = servers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect();
    }
}

/// The settings for a language (by its name, e.g. "C++", or VS Code id, e.g. "cpp").
pub fn custom_for(language: &str) -> Option<CustomServer> {
    let c = CUSTOM.read().ok()?;
    let id = crate::snippets::id_of_language(language);
    let lower = language.to_ascii_lowercase();
    c.get(&lower).or_else(|| id.and_then(|i| c.get(i))).cloned()
}

/// The settings for a server: those of any language it serves.
fn custom_for_kind(kind: ServerKind) -> Option<CustomServer> {
    kind.languages().iter().find_map(|l| custom_for(l))
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

/// Folders where installers put language servers, after PATH.
fn extra_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = node_bin_dir() {
        out.push(d);
    }
    if let Some(h) = home() {
        out.push(h.join(".cargo").join("bin"));
        out.push(std::env::var_os("GOPATH").map_or_else(|| h.join("go"), PathBuf::from).join("bin"));
        out.push(h.join(".local").join("bin"));
    }
    if cfg!(windows) {
        if let Some(a) = std::env::var_os("APPDATA").map(PathBuf::from) {
            out.push(a.join("npm"));
            out.extend(subdirs(&a.join("Python")).into_iter().map(|d| d.join("Scripts")));
        }
        if let Some(l) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            out.extend(subdirs(&l.join("Programs").join("Python")).into_iter().map(|d| d.join("Scripts")));
        }
        for pf in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(p) = std::env::var_os(pf).map(PathBuf::from) {
                out.push(p.join("LLVM").join("bin"));
                out.push(p.join("Go").join("bin"));
            }
        }
    }
    out
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    // Newest version first (folder names sort well enough by version).
    v.sort();
    v.reverse();
    v
}

/// A program by name, on PATH or in the usual install folders (with .exe/.cmd/.bat on Windows).
pub fn find_exe(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    let path_dirs = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    path_dirs.into_iter().chain(extra_dirs()).find_map(|d| {
        exts.iter().map(|e| d.join(format!("{name}{e}"))).find(|p| p.is_file())
    })
}

/// Wyven's own npm folder for language servers.
pub fn servers_dir() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("servers"))
}

fn node_bin_dir() -> Option<PathBuf> {
    servers_dir().map(|d| d.join("node_modules").join(".bin"))
}

pub fn node() -> Option<PathBuf> {
    find_exe("node")
}

/// The script of an npm package's command (from its package.json `bin`), in Wyven's server
/// folder, started with node (no console window, no .cmd shim).
fn npm_script(package: &str, bin: &str) -> Option<PathBuf> {
    let dir = servers_dir()?.join("node_modules").join(package);
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let rel = match &v["bin"] {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Object(o) => o.get(bin).or_else(|| o.values().next())?.as_str()?.to_string(),
        _ => return None,
    };
    let script = dir.join(rel);
    script.is_file().then_some(script)
}

/// An npm server: Wyven's copy (with node) or a global install.
fn npm_server(package: &str, bin: &str, args: &[&str]) -> Option<(PathBuf, Vec<String>)> {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    if let (Some(script), Some(node)) = (npm_script(package, bin), node()) {
        let mut a = vec![script.display().to_string()];
        a.extend(args);
        return Some((node, a));
    }
    find_exe(bin).map(|p| (p, args))
}

fn exe_server(name: &str, args: &[&str]) -> Option<(PathBuf, Vec<String>)> {
    find_exe(name).map(|p| (p, args.iter().map(|s| s.to_string()).collect()))
}

/// rust-analyzer: rustup's `~/.cargo/bin/rust-analyzer` is only a proxy that fails without the
/// component, so the toolchain's own binary counts first and the proxy only if a toolchain has it.
fn rust_analyzer() -> Option<(PathBuf, Vec<String>)> {
    let exe = if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" };
    let toolchains = home().map(|h| h.join(".rustup").join("toolchains")).map(|t| subdirs(&t)).unwrap_or_default();
    // The default (stable) toolchain first.
    let mut toolchains = toolchains;
    toolchains.sort_by_key(|t| !t.file_name().is_some_and(|n| n.to_string_lossy().starts_with("stable")));
    if let Some(p) = toolchains.iter().map(|t| t.join("bin").join(exe)).find(|p| p.is_file()) {
        return Some((p, Vec::new()));
    }
    let found = find_exe("rust-analyzer")?;
    let proxy = found.parent().is_some_and(|d| d.ends_with(Path::new(".cargo").join("bin")));
    (!proxy).then(|| (found, Vec::new()))
}

/// clangd: PATH, LLVM, the copy of VS Code's clangd extension or of Visual Studio.
fn clangd() -> Option<(PathBuf, Vec<String>)> {
    let args = vec!["--background-index".to_string(), "--header-insertion=never".to_string()];
    if let Some(p) = find_exe("clangd") {
        return Some((p, args));
    }
    let exe = if cfg!(windows) { "clangd.exe" } else { "clangd" };
    // VS Code's clangd extension downloads it into its global storage.
    let storage = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|a| a.join("Code").join("User").join("globalStorage").join("llvm-vs-code-extensions.vscode-clangd").join("install"));
    for version in storage.map(|s| subdirs(&s)).unwrap_or_default() {
        for inner in subdirs(&version) {
            let p = inner.join("bin").join(exe);
            if p.is_file() {
                return Some((p, args));
            }
        }
    }
    // Visual Studio's C++ workload ships one.
    for pf in ["ProgramFiles", "ProgramFiles(x86)"] {
        let Some(base) = std::env::var_os(pf).map(|p| PathBuf::from(p).join("Microsoft Visual Studio")) else { continue };
        for year in subdirs(&base) {
            for edition in subdirs(&year) {
                let p = edition.join("VC").join("Tools").join("Llvm").join("x64").join("bin").join(exe);
                if p.is_file() {
                    return Some((p, args));
                }
            }
        }
    }
    None
}

/// Eclipse JDT LS: `jdtls` on PATH, else the copy in VS Code's Java extension (Red Hat) with the
/// Java runtime that comes with it. Its workspace data goes into a temp folder per project.
fn jdtls(root: &Path) -> Option<(PathBuf, Vec<String>)> {
    if cfg!(windows) {
        for n in ["jdtls.cmd", "jdtls.bat", "jdtls.exe"] {
            if let Some(p) = find_exe(n.trim_end_matches(".cmd").trim_end_matches(".bat").trim_end_matches(".exe"))
                .filter(|p| p.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(n)))
            {
                return Some((p, Vec::new()));
            }
        }
    } else if let Some(p) = find_exe("jdtls") {
        return Some((p, Vec::new()));
    }
    let exts = home()?.join(".vscode").join("extensions");
    let ext = subdirs(&exts).into_iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("redhat.java-")))?;
    let server = ext.join("server");
    let launcher = std::fs::read_dir(server.join("plugins"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("org.eclipse.equinox.launcher_")))?;
    let java_exe = if cfg!(windows) { "java.exe" } else { "java" };
    let java = subdirs(&ext.join("jre")).into_iter().map(|j| j.join("bin").join(java_exe)).find(|p| p.is_file()).or_else(|| find_exe("java"))?;
    let config = server.join(if cfg!(windows) { "config_win" } else if cfg!(target_os = "macos") { "config_mac" } else { "config_linux" });
    let hash = root.to_string_lossy().bytes().fold(5381u64, |h, b| h.wrapping_mul(33) ^ u64::from(b));
    let data = std::env::temp_dir().join("wyven-jdtls").join(format!("{hash:x}"));
    let args = [
        "-Declipse.application=org.eclipse.jdt.ls.core.id1",
        "-Dosgi.bundles.defaultStartLevel=4",
        "-Declipse.product=org.eclipse.jdt.ls.core.product",
        "-Xmx1G",
        "--add-modules=ALL-SYSTEM",
        "--add-opens",
        "java.base/java.util=ALL-UNNAMED",
        "--add-opens",
        "java.base/java.lang=ALL-UNNAMED",
        "-jar",
    ];
    let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    a.push(launcher.display().to_string());
    a.extend(["-configuration".into(), config.display().to_string(), "-data".into(), data.display().to_string()]);
    Some((java, a))
}

/// What happens when a server is missing.
pub struct Missing {
    /// The message for the status bar.
    pub message: String,
    /// `false`: say nothing (a language without a built-in server that is not configured).
    pub tell: bool,
}

impl Missing {
    fn new(kind: ServerKind) -> Self {
        let how = match install_command(kind) {
            Some(_) => "Alt → c → i installs it".to_string(),
            None => manual_hint(kind).to_string(),
        };
        Self { message: format!("No {} language server found ({}): {how}", kind.label(), server_name(kind)), tell: true }
    }
}

/// The name of the server Wyven looks for.
pub fn server_name(kind: ServerKind) -> &'static str {
    match kind {
        ServerKind::CSharp => "Roslyn",
        ServerKind::TypeScript => "tsc --lsp",
        ServerKind::Html | ServerKind::Css | ServerKind::Json => "vscode-langservers-extracted",
        ServerKind::Python => "Pyright or pylsp",
        ServerKind::Rust => "rust-analyzer",
        ServerKind::Cpp => "clangd",
        ServerKind::Go => "gopls",
        ServerKind::Java => "Eclipse JDT LS",
        ServerKind::Php => "Intelephense",
        ServerKind::Shell => "bash-language-server",
        ServerKind::Yaml => "yaml-language-server",
        ServerKind::Other(_) => "from settings.toml",
    }
}

fn manual_hint(kind: ServerKind) -> &'static str {
    match kind {
        ServerKind::CSharp => "install the C# extension in VS Code or set WYVEN_CSHARP_SERVER",
        ServerKind::Java => "install \"Language Support for Java by Red Hat\" in VS Code, or put jdtls on PATH",
        _ => "set it in settings.toml under [lsp]",
    }
}

/// The command that installs a server (typed into a terminal), if Wyven knows one.
pub fn install_command(kind: ServerKind) -> Option<String> {
    let npm = |packages: &str| {
        let dir = servers_dir()?;
        Some(format!("npm install --prefix \"{}\" {packages}", dir.display()))
    };
    match kind {
        ServerKind::TypeScript | ServerKind::Html | ServerKind::Css | ServerKind::Json => npm("typescript vscode-langservers-extracted"),
        ServerKind::Python => npm("pyright"),
        ServerKind::Php => npm("intelephense"),
        ServerKind::Shell => npm("bash-language-server"),
        ServerKind::Yaml => npm("yaml-language-server"),
        ServerKind::Rust => Some("rustup component add rust-analyzer".into()),
        ServerKind::Go => Some("go install golang.org/x/tools/gopls@latest".into()),
        ServerKind::Cpp if cfg!(windows) => Some("winget install --id LLVM.LLVM -e".into()),
        _ => None,
    }
}

/// The server for `kind`: the user's own from settings.toml, else Wyven's built-in choice.
/// `Ok(None)`: the built-in servers (C#, TypeScript, HTML/CSS/JSON) are found elsewhere.
pub fn find(kind: ServerKind, root: &Path) -> Result<Option<(PathBuf, Vec<String>)>, Missing> {
    if let Some(c) = custom_for_kind(kind)
        && !c.command.trim().is_empty()
    {
        return match find_exe(c.command.trim()) {
            Some(p) => Ok(Some((p, c.args))),
            None => Err(Missing { message: format!("{} language server \"{}\" (settings.toml) not found", kind.label(), c.command.trim()), tell: true }),
        };
    }
    let found = match kind {
        ServerKind::CSharp | ServerKind::TypeScript | ServerKind::Html | ServerKind::Css | ServerKind::Json => return Ok(None),
        ServerKind::Python => npm_server("pyright", "pyright-langserver", &["--stdio"])
            .or_else(|| exe_server("basedpyright-langserver", &["--stdio"]))
            .or_else(|| exe_server("pylsp", &[])),
        ServerKind::Rust => rust_analyzer(),
        ServerKind::Cpp => clangd(),
        ServerKind::Go => exe_server("gopls", &[]),
        ServerKind::Java => jdtls(root),
        ServerKind::Php => npm_server("intelephense", "intelephense", &["--stdio"]).or_else(|| exe_server("phpactor", &["language-server"])),
        ServerKind::Shell => npm_server("bash-language-server", "bash-language-server", &["start"]),
        ServerKind::Yaml => npm_server("yaml-language-server", "yaml-language-server", &["--stdio"]),
        ServerKind::Other(_) => return Err(Missing { message: String::new(), tell: false }),
    };
    found.map(Some).ok_or_else(|| Missing::new(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_pick_and_switch_off_servers() {
        let mut map = BTreeMap::new();
        map.insert("Go".to_string(), CustomServer { command: "my-gopls".into(), args: vec!["-v".into()], enabled: true });
        map.insert("cpp".to_string(), CustomServer { enabled: false, ..Default::default() });
        map.insert("toml".to_string(), CustomServer { command: "taplo".into(), args: vec!["lsp".into(), "stdio".into()], enabled: true });
        configure(&map);
        assert_eq!(custom_for("Go").unwrap().command, "my-gopls");
        // By the VS Code id too.
        assert!(!custom_for("C++").unwrap().enabled);
        assert_eq!(ServerKind::for_language("C++"), None);
        assert_eq!(ServerKind::for_language("C"), Some(ServerKind::Cpp));
        // A language without a built-in server gets one from the settings.
        assert_eq!(ServerKind::for_language("TOML"), Some(ServerKind::Other("TOML")));
        assert_eq!(ServerKind::for_language("Markdown"), None);
        // A configured program that does not exist is reported, not silently ignored.
        let e = find(ServerKind::Go, Path::new(".")).unwrap_err();
        assert!(e.tell && e.message.contains("my-gopls"), "{}", e.message);
        configure(&BTreeMap::new());
        assert_eq!(ServerKind::for_language("C++"), Some(ServerKind::Cpp));
        assert_eq!(ServerKind::for_language("TOML"), None);
    }

    #[test]
    fn missing_servers_say_how_to_get_them() {
        assert!(install_command(ServerKind::Go).unwrap().contains("gopls"));
        assert!(install_command(ServerKind::Python).unwrap().contains("--prefix"));
        assert!(install_command(ServerKind::Java).is_none());
        assert!(Missing::new(ServerKind::Go).message.contains("Alt → c → i"));
        assert!(Missing::new(ServerKind::Java).message.contains("Red Hat"));
    }

    /// Starts every installed server on a small project with a mistake and waits for its error.
    /// `cargo test -p wyven-app real_servers -- --ignored --nocapture`
    #[test]
    #[ignore = "needs installed language servers"]
    fn real_servers_report_errors() {
        use crate::lsp::LanguageServer;
        type Case<'a> = (ServerKind, &'a [(&'a str, &'a str)], &'a str);
        let cases: &[Case] = &[
            (ServerKind::Python, &[], "main.py"),
            (ServerKind::Rust, &[("Cargo.toml", "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")], "src/main.rs"),
            (ServerKind::Cpp, &[], "main.c"),
            (ServerKind::Go, &[("go.mod", "module probe\n\ngo 1.21\n")], "main.go"),
            (ServerKind::Java, &[], "Main.java"),
            (ServerKind::Php, &[], "index.php"),
            (ServerKind::Shell, &[], "run.sh"),
            (ServerKind::Yaml, &[], "a.yml"),
        ];
        let broken = |file: &str| match file.rsplit('.').next().unwrap() {
            "py" => "def f():\n    return undefined_name\n",
            "rs" => "fn main() {\n    let x: i32 = \"text\";\n}\n",
            "c" => "int main(void) {\n    return missing;\n}\n",
            "go" => "package main\n\nfunc main() {\n\tx := 1\n}\n",
            "java" => "public class Main {\n    void m() { int x = \"text\"; }\n}\n",
            "php" => "<?php\nfunction f( {\n",
            "sh" => "greet_user() {\n  echo hi\n}\ngreet_u",
            _ => "key: [unclosed\n",
        };
        let mut found = 0;
        for (kind, extra, file) in cases {
            let dir = std::env::temp_dir().join(format!("wyven-probe-{}-{}", kind.label().replace('/', ""), std::process::id()));
            if let Err(e) = crate::lsp::find_server(*kind, &dir) {
                println!("{:8} skipped: {e}", kind.label());
                continue;
            }
            found += 1;
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            for (name, text) in *extra {
                std::fs::write(dir.join(name), text).unwrap();
            }
            let text = broken(file);
            std::fs::write(&path, text).unwrap();
            let mut server = LanguageServer::start(*kind, &dir, || {}).unwrap();
            let started = std::time::Instant::now();
            let mut result = None;
            // bash-language-server reports errors only through shellcheck: ask for completion.
            let complete = *kind == ServerKind::Shell;
            let rope = wyven_buffer::Rope::from_str(text);
            let mut asked: Option<std::time::Instant> = None;
            while started.elapsed() < std::time::Duration::from_secs(120) {
                for e in server.poll() {
                    if let crate::lsp::Event::Completion { items, .. } = e
                        && let Some(i) = items.iter().find(|i| i.label == "greet_user")
                    {
                        result = Some(format!("completion: {}", i.label));
                    }
                }
                if !server.is_open(&path) {
                    server.open(&path, text.to_string(), 1);
                }
                // Asked again now and then: the server analyzes the file in the background.
                if complete && server.is_open(&path) && server.status == crate::lsp::Status::Ready && asked.is_none_or(|t: std::time::Instant| t.elapsed().as_secs() >= 2) {
                    let end = rope.len_chars();
                    server.completion(&path, &rope, end, end - "greet_u".len(), None);
                    asked = Some(std::time::Instant::now());
                }
                server.tick(std::time::Instant::now());
                if !complete && let Some(d) = server.diagnostics.values().flatten().next() {
                    result = Some(d.message.clone());
                }
                if result.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            server.shutdown();
            println!("{:8} {:?} after {:.1} s: {:?}", kind.label(), server.status, started.elapsed().as_secs_f32(), result);
            assert!(result.is_some(), "{}: no error reported", kind.label());
            let _ = std::fs::remove_dir_all(&dir);
        }
        println!("{found} servers checked");
    }
}
