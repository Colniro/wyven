//! Debug adapters for scripts: Python (debugpy) and Node.js (js-debug).
//!
//! - **debugpy** (MIT) runs as `python -m debugpy.adapter` over stdio: installed with pip, or the
//!   copy in VS Code's Python Debugger extension.
//! - **js-debug** (MIT, VS Code's JavaScript debugger) runs as a DAP server on a TCP port
//!   (`node dapDebugServer.js <port>`). For every program it starts a child session that the
//!   client has to open as a second connection (`startDebugging`). Wyven downloads the
//!   standalone server from GitHub into `%APPDATA%\Wyven\js-debug` (Alt → d → i).
//!
//! - **CodeLLDB** (MIT) debugs Rust, C and C++: the `adapter` folder of its VS Code extension
//!   is a stand-alone DAP server over stdio. Wyven downloads the extension package from GitHub
//!   into `%APPDATA%\Wyven\codelldb` (Alt → d → i) or uses VS Code's copy. Rust is built with
//!   `cargo build`, a single C/C++ file with clang or gcc (`-g -O0`).
//! - **Delve** (MIT) debugs Go: `dlv dap` is a DAP server on a TCP port.
//!
//! They start the program through `runInTerminal` in a console window of its own, so it can read
//! input, like the .NET programs (Delve shows the program's output in Problems → Output).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use wyven_dap::{json, Value};

/// Which adapter a file is debugged with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    Python,
    Node,
    /// A Cargo project, with CodeLLDB.
    Rust,
    /// A single C or C++ file, with CodeLLDB.
    Native,
    Go,
}

impl ScriptKind {
    pub fn for_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "py" | "pyw" => Some(Self::Python),
            "js" | "mjs" | "cjs" => Some(Self::Node),
            "rs" => Some(Self::Rust),
            "c" | "cc" | "cpp" | "cxx" | "c++" => Some(Self::Native),
            "go" => Some(Self::Go),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Python => "Python",
            Self::Node => "Node.js",
            Self::Rust => "Rust",
            Self::Native => "C/C++",
            Self::Go => "Go",
        }
    }

    /// `adapterID` for `initialize`.
    pub fn adapter_id(self) -> &'static str {
        match self {
            Self::Python => "debugpy",
            Self::Node => "pwa-node",
            Self::Rust | Self::Native => "lldb",
            Self::Go => "go",
        }
    }

    /// Exception breakpoints: stop on exceptions nobody catches (Rust: on a panic).
    pub fn exception_filters(self) -> Value {
        match self {
            Self::Python | Self::Node => json!(["uncaught"]),
            Self::Rust => json!(["rust_panic"]),
            Self::Native => json!(["cpp_throw"]),
            Self::Go => json!([]),
        }
    }

    /// The console window stays open at the end (debugpy does that by itself).
    pub fn pause_at_exit(self) -> bool {
        matches!(self, Self::Node | Self::Rust | Self::Native)
    }

    /// What Alt → d → i installs for it.
    pub fn adapter_name(self) -> &'static str {
        match self {
            Self::Python => "debugpy",
            Self::Node => "js-debug",
            Self::Rust | Self::Native => "CodeLLDB",
            Self::Go => "Delve",
        }
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

fn hidden(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let _ = cmd;
}

/// The copy of debugpy in VS Code's Python Debugger extension (its `libs` folder).
fn bundled_debugpy() -> Option<PathBuf> {
    let exts = home()?.join(".vscode").join("extensions");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(exts)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("ms-python.debugpy-")))
        .collect();
    dirs.sort();
    dirs.into_iter().rev().map(|d| d.join("bundled").join("libs")).find(|l| l.join("debugpy").is_dir())
}

/// How to start debugpy's adapter: Python and the extra environment (PYTHONPATH to VS Code's
/// copy when debugpy is not installed for this Python).
pub fn python_adapter(dir: &Path) -> Result<(PathBuf, Vec<(String, String)>), String> {
    let python = crate::tasks::python_exe(dir);
    let python = crate::servers::find_exe(&python).unwrap_or_else(|| PathBuf::from(&python));
    let mut check = Command::new(&python);
    check.args(["-c", "import debugpy"]).stdout(Stdio::null()).stderr(Stdio::null());
    hidden(&mut check);
    match check.status() {
        Ok(s) if s.success() => return Ok((python, Vec::new())),
        Ok(_) => {}
        Err(e) => return Err(format!("Python does not start ({}): {e}", python.display())),
    }
    let libs = bundled_debugpy().ok_or("debugpy is not installed: Alt → d → i installs it (pip install debugpy)")?;
    let mut path = libs.display().to_string();
    if let Ok(old) = std::env::var("PYTHONPATH")
        && !old.is_empty()
    {
        path = format!("{path}{}{old}", if cfg!(windows) { ';' } else { ':' });
    }
    Ok((python, vec![("PYTHONPATH".into(), path)]))
}

/// `launch` arguments for debugpy.
pub fn python_launch(file: &Path, python: &Path) -> Value {
    let dir = file.parent().unwrap_or(Path::new("."));
    json!({
        "type": "python", "request": "launch", "name": "Wyven",
        "program": file.display().to_string(), "cwd": dir.display().to_string(),
        "python": [python.display().to_string()],
        "console": "externalTerminal", "justMyCode": true,
        "waitOnNormalExit": true, "waitOnAbnormalExit": true,
    })
}

/// Wyven's copy of js-debug.
pub fn js_debug_dir() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("js-debug"))
}

/// js-debug's DAP server script.
pub fn js_debug_server() -> Option<PathBuf> {
    let dir = js_debug_dir()?;
    [dir.join("js-debug").join("src").join("dapDebugServer.js"), dir.join("src").join("dapDebugServer.js")].into_iter().find(|p| p.is_file())
}

/// `launch` arguments for js-debug.
pub fn node_launch(file: &Path) -> Value {
    let dir = file.parent().unwrap_or(Path::new("."));
    json!({
        "type": "pwa-node", "request": "launch", "name": "Wyven",
        "program": file.display().to_string(), "cwd": dir.display().to_string(),
        "console": "externalTerminal", "skipFiles": ["<node_internals>/**"],
    })
}

/// Starts js-debug's server on a free port; returns the process and its address.
pub fn start_js_debug() -> Result<(Child, String), String> {
    let node = crate::servers::node().ok_or("Node.js was not found (needed to debug JavaScript)")?;
    let script = js_debug_server().ok_or("The JavaScript debugger (js-debug) is not installed: Alt → d → i installs it")?;
    let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
    let mut cmd = Command::new(&node);
    cmd.arg(&script).arg(port.to_string()).arg("127.0.0.1").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    hidden(&mut cmd);
    let child = cmd.spawn().map_err(|e| format!("js-debug does not start: {e}"))?;
    Ok((child, format!("127.0.0.1:{port}")))
}

/// Connects to an adapter on a TCP port (js-debug, Delve), waiting a little until it listens.
pub fn connect_when_ready(addr: &str, sink: impl Fn(wyven_dap::Incoming) + Send + Clone + 'static) -> Result<wyven_dap::Client, String> {
    let mut last = String::new();
    for _ in 0..100 {
        match wyven_dap::Client::connect(addr, sink.clone()) {
            Ok(c) => return Ok(c),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(format!("The debugger does not answer on {addr}: {last}"))
}

/// The newest release of a GitHub repository: its tag and the bytes of the first asset whose
/// name `pick` accepts (blocking).
fn download_release(repo: &str, pick: impl Fn(&str) -> bool) -> Result<(String, Vec<u8>), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(300))).build().into();
    let api = format!("https://api.github.com/repos/{repo}/releases/latest");
    let text = agent
        .get(&api)
        .header("User-Agent", "Wyven")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub: {e}"))?
        .into_body()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let release: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let asset = release["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"].as_str().is_some_and(&pick)))
        .ok_or_else(|| format!("No download for this system in the newest release of {repo}"))?;
    let url = asset["browser_download_url"].as_str().ok_or("no download address")?;
    let bytes = agent
        .get(url)
        .header("User-Agent", "Wyven")
        .call()
        .map_err(|e| format!("{url}: {e}"))?
        .into_body()
        .with_config()
        .limit(300 << 20)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    Ok((release["tag_name"].as_str().unwrap_or("").to_string(), bytes))
}

/// Writes an archive into a fresh `dir` and unpacks it there with `tar` (it comes with
/// Windows 10 and later and reads .tar.gz and .zip/.vsix alike).
fn unpack_into(dir: &Path, name: &str, bytes: Vec<u8>) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let archive = dir.join(name);
    std::fs::write(&archive, bytes).map_err(|e| e.to_string())?;
    let mut tar = Command::new("tar");
    tar.arg("-xf").arg(&archive).arg("-C").arg(dir);
    hidden(&mut tar);
    let out = tar.output().map_err(|e| format!("tar: {e}"))?;
    let _ = std::fs::remove_file(&archive);
    if !out.status.success() {
        return Err(format!("Unpacking failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

/// Downloads the newest js-debug DAP server from GitHub and unpacks it (blocking: call it on
/// another thread). Returns its version.
pub fn install_js_debug() -> Result<String, String> {
    let (tag, bytes) = download_release("microsoft/vscode-js-debug", |n| n.starts_with("js-debug-dap-") && n.ends_with(".tar.gz"))?;
    unpack_into(&js_debug_dir().ok_or("no config folder")?, "js-debug.tar.gz", bytes)?;
    js_debug_server().ok_or("dapDebugServer.js missing after unpacking")?;
    Ok(tag)
}

/// CodeLLDB's name for this system ("win32-x64", "linux-arm64" …).
fn codelldb_platform() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "win32-x64",
        ("windows", "aarch64") => "win32-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "x86_64") => "darwin-x64",
        ("macos", "aarch64") => "darwin-arm64",
        _ => return None,
    })
}

/// Wyven's copy of CodeLLDB.
pub fn codelldb_dir() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("codelldb"))
}

/// CodeLLDB's adapter: Wyven's copy, else the one of VS Code's extension.
pub fn codelldb_exe() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "codelldb.exe" } else { "codelldb" };
    let own = codelldb_dir().map(|d| d.join("extension").join("adapter").join(exe));
    let vscode = home().and_then(|h| {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(h.join(".vscode").join("extensions"))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("vadimcn.vscode-lldb-")))
            .collect();
        dirs.sort();
        dirs.pop().map(|d| d.join("adapter").join(exe))
    });
    own.into_iter().chain(vscode).find(|p| p.is_file())
}

/// Downloads CodeLLDB (MIT) from GitHub: the VS Code extension package, whose `adapter`
/// folder is a stand-alone DAP server (blocking). Returns its version.
pub fn install_codelldb() -> Result<String, String> {
    let platform = codelldb_platform().ok_or("CodeLLDB has no build for this system")?;
    let file = format!("codelldb-{platform}.vsix");
    let (tag, bytes) = download_release("vadimcn/codelldb", |n| n == file)?;
    unpack_into(&codelldb_dir().ok_or("no config folder")?, "codelldb.zip", bytes)?;
    codelldb_exe().ok_or("codelldb missing after unpacking")?;
    Ok(tag)
}

/// The Cargo project a file belongs to (the nearest folder with a Cargo.toml).
pub fn cargo_root(file: &Path) -> Option<PathBuf> {
    file.ancestors().skip(1).find(|d| d.join("Cargo.toml").is_file()).map(Path::to_path_buf)
}

/// A program `cargo build` made: its target name, main source file and executable.
#[derive(Debug, Clone, PartialEq)]
pub struct Artifact {
    pub name: String,
    pub src: PathBuf,
    pub exe: PathBuf,
}

/// Reads `cargo build --message-format=json`: the programs built and the errors (rendered).
pub fn cargo_messages(stdout: &str) -> (Vec<Artifact>, Vec<String>) {
    let (mut programs, mut errors) = (Vec::new(), Vec::new());
    for line in stdout.lines() {
        let Ok(m) = serde_json::from_str::<Value>(line) else { continue };
        match m["reason"].as_str() {
            Some("compiler-artifact") => {
                let is_bin = m["target"]["kind"].as_array().is_some_and(|k| k.iter().any(|k| k == "bin"));
                if let (true, Some(exe), Some(src)) = (is_bin, m["executable"].as_str(), m["target"]["src_path"].as_str()) {
                    programs.push(Artifact { name: m["target"]["name"].as_str().unwrap_or("").into(), src: src.into(), exe: exe.into() });
                }
            }
            Some("compiler-message") if m["message"]["level"] == "error" => {
                if let Some(r) = m["message"]["rendered"].as_str() {
                    errors.push(r.trim_end().to_string());
                }
            }
            _ => {}
        }
    }
    (programs, errors)
}

/// The program to debug for `file`: the one whose main file it is, else the only one, else the
/// one named like the package folder.
pub fn pick_program(programs: &[Artifact], file: &Path, root: &Path) -> Option<PathBuf> {
    let norm = |p: &Path| p.to_string_lossy().to_lowercase().replace('\\', "/");
    if let Some(a) = programs.iter().find(|a| norm(&a.src) == norm(file)) {
        return Some(a.exe.clone());
    }
    if let [one] = programs {
        return Some(one.exe.clone());
    }
    let folder = root.file_name()?.to_string_lossy().replace('-', "_");
    programs.iter().find(|a| a.name.replace('-', "_") == folder).or(programs.first()).map(|a| a.exe.clone())
}

/// Builds the Cargo project of `file` with debug info; returns the program and the project
/// folder (blocking).
pub fn build_rust(file: &Path) -> Result<(PathBuf, PathBuf), String> {
    let root = cargo_root(file).ok_or("No Cargo.toml above this file: Rust is debugged as a Cargo project")?;
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--message-format=json"]).current_dir(&root).stdin(Stdio::null());
    hidden(&mut cmd);
    let out = cmd.output().map_err(|e| format!("cargo does not start: {e}"))?;
    let (programs, errors) = cargo_messages(&String::from_utf8_lossy(&out.stdout));
    if !out.status.success() {
        let first = errors.first().cloned().unwrap_or_else(|| String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("").to_string());
        return Err(format!("Build failed ({} error(s)): {}", errors.len().max(1), first.lines().next().unwrap_or("")));
    }
    let exe = pick_program(&programs, file, &root).ok_or("The project has no program to run (no [[bin]] / src/main.rs)")?;
    Ok((exe, root))
}

/// A C or C++ compiler on PATH for this file.
fn c_compiler(file: &Path) -> Option<PathBuf> {
    let cpp = file.extension().is_some_and(|e| e != "c");
    let names: &[&str] = if cpp { &["clang++", "g++", "c++"] } else { &["clang", "gcc", "cc"] };
    names.iter().find_map(|n| crate::servers::find_exe(&if cfg!(windows) { format!("{n}.exe") } else { n.to_string() }))
}

/// Compiles a single C/C++ file with debug info into Wyven's temp folder (blocking).
pub fn build_native(file: &Path) -> Result<PathBuf, String> {
    let cc = c_compiler(file).ok_or("No C/C++ compiler found (clang or gcc on PATH)")?;
    let dir = std::env::temp_dir().join("wyven-debug");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = file.file_stem().map_or("program".into(), |s| s.to_string_lossy().into_owned());
    let exe = dir.join(if cfg!(windows) { format!("{stem}.exe") } else { stem });
    let mut cmd = Command::new(&cc);
    cmd.args(["-g", "-O0"]).arg(file).arg("-o").arg(&exe).stdin(Stdio::null());
    hidden(&mut cmd);
    let out = cmd.output().map_err(|e| format!("{} does not start: {e}", cc.display()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Compiling failed: {}", err.lines().find(|l| l.contains("error")).unwrap_or(err.trim())));
    }
    Ok(exe)
}

/// `launch` arguments for CodeLLDB.
pub fn lldb_launch(program: &Path, cwd: &Path, language: &str) -> Value {
    json!({
        "type": "lldb", "request": "launch", "name": "Wyven",
        "program": program.display().to_string(), "args": [], "cwd": cwd.display().to_string(),
        "terminal": "external", "sourceLanguages": [language],
    })
}

/// Delve: on PATH or where `go install` puts it.
pub fn dlv_exe() -> Option<PathBuf> {
    let name = if cfg!(windows) { "dlv.exe" } else { "dlv" };
    crate::servers::find_exe(name).or_else(|| {
        let gopath = std::env::var_os("GOPATH").map(PathBuf::from).or_else(|| home().map(|h| h.join("go")))?;
        Some(gopath.join("bin").join(name)).filter(|p| p.is_file())
    })
}

/// Starts `dlv dap` on a free port; returns the process and its address.
pub fn start_dlv(dir: &Path) -> Result<(Child, String), String> {
    let dlv = dlv_exe().ok_or("Delve (dlv) is not installed: Alt → d → i installs it (needs Go)")?;
    let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
    let mut cmd = Command::new(&dlv);
    cmd.args(["dap", "--listen", &format!("127.0.0.1:{port}")]).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    hidden(&mut cmd);
    let child = cmd.spawn().map_err(|e| format!("Delve does not start: {e}"))?;
    Ok((child, format!("127.0.0.1:{port}")))
}

/// `launch` arguments for Delve: the package (folder) of the file.
pub fn go_launch(file: &Path) -> Value {
    let dir = file.parent().unwrap_or(Path::new("."));
    json!({
        "type": "go", "request": "launch", "name": "Wyven", "mode": "debug",
        "program": dir.display().to_string(), "cwd": dir.display().to_string(),
    })
}

/// Installs Delve with `go install` (blocking).
pub fn install_delve() -> Result<String, String> {
    let go = crate::servers::find_exe(if cfg!(windows) { "go.exe" } else { "go" }).ok_or("Go is not installed (go.dev/dl), Delve needs it")?;
    let mut cmd = Command::new(go);
    cmd.args(["install", "github.com/go-delve/delve/cmd/dlv@latest"]).stdin(Stdio::null());
    hidden(&mut cmd);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    dlv_exe().map(|p| p.display().to_string()).ok_or_else(|| "dlv not found after go install".into())
}

/// The adapter's `runInTerminal` request: starts the program in a console window of its own.
pub fn run_in_terminal(args: &Value, pause: bool) -> Result<Child, String> {
    let list: Vec<String> = args["args"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let (program, rest) = list.split_first().ok_or("runInTerminal without a program")?;
    let cwd = args["cwd"].as_str().filter(|c| !c.is_empty()).map(PathBuf::from);
    let mut cmd = if pause && cfg!(windows) {
        // cmd /c "…" & pause: the window stays open to read the output.
        let mut c = Command::new("cmd");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let quoted: Vec<String> = list.iter().map(|a| format!("\"{a}\"")).collect();
            c.raw_arg(format!("/c \"{} & echo. & pause\"", quoted.join(" ")));
        }
        c
    } else {
        let mut c = Command::new(program);
        c.args(rest);
        c
    };
    if let Some(dir) = &cwd {
        cmd.current_dir(dir);
    }
    if let Some(env) = args["env"].as_object() {
        for (k, v) in env {
            match v.as_str() {
                Some(v) => {
                    cmd.env(k, v);
                }
                None => {
                    cmd.env_remove(k);
                }
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0010); // CREATE_NEW_CONSOLE
    }
    cmd.spawn().map_err(|e| format!("{program} does not start: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_pick_their_debugger() {
        assert_eq!(ScriptKind::for_path(Path::new("a.py")), Some(ScriptKind::Python));
        assert_eq!(ScriptKind::for_path(Path::new("App.MJS")), Some(ScriptKind::Node));
        assert_eq!(ScriptKind::for_path(Path::new("Program.cs")), None);
        let l = python_launch(Path::new("C:/p/main.py"), Path::new("python"));
        assert_eq!((l["console"].as_str(), l["justMyCode"].as_bool()), (Some("externalTerminal"), Some(true)));
        assert_eq!(node_launch(Path::new("C:/p/app.js"))["type"], "pwa-node");
        assert_eq!(ScriptKind::for_path(Path::new("src/main.rs")), Some(ScriptKind::Rust));
        assert_eq!(ScriptKind::for_path(Path::new("a.cpp")), Some(ScriptKind::Native));
        assert_eq!(ScriptKind::for_path(Path::new("main.go")), Some(ScriptKind::Go));
        assert_eq!(lldb_launch(Path::new("t.exe"), Path::new("."), "rust")["terminal"], "external");
    }

    #[test]
    fn cargo_output_names_the_program() {
        let out = [
            r#"{"reason":"compiler-artifact","target":{"kind":["lib"],"name":"t","src_path":"C:/p/src/lib.rs"},"executable":null}"#,
            r#"{"reason":"compiler-artifact","target":{"kind":["bin"],"name":"t","src_path":"C:\\p\\src\\main.rs"},"executable":"C:/p/target/debug/t.exe"}"#,
            r#"{"reason":"compiler-artifact","target":{"kind":["bin"],"name":"tool","src_path":"C:\\p\\src\\bin\\tool.rs"},"executable":"C:/p/target/debug/tool.exe"}"#,
            r#"{"reason":"compiler-message","message":{"level":"warning","rendered":"warning: x"}}"#,
            r#"{"reason":"compiler-message","message":{"level":"error","rendered":"error[E0308]: mismatched types\n"}}"#,
            "not json",
        ]
        .join("\n");
        let (programs, errors) = cargo_messages(&out);
        assert_eq!(programs.len(), 2);
        assert_eq!(errors, ["error[E0308]: mismatched types"]);
        // The file's own program, else the one named like the folder.
        assert_eq!(pick_program(&programs, Path::new("C:/p/src/bin/tool.rs"), Path::new("C:/p")), Some(PathBuf::from("C:/p/target/debug/tool.exe")));
        assert_eq!(pick_program(&programs, Path::new("C:/p/src/other.rs"), Path::new("C:/t")), Some(PathBuf::from("C:/p/target/debug/t.exe")));
        assert_eq!(pick_program(&[], Path::new("C:/p/src/main.rs"), Path::new("C:/p")), None);
    }

    /// Downloads CodeLLDB like Alt → d → i: `cargo test -p wyven-app -- --ignored install_codelldb`
    #[test]
    #[ignore = "downloads CodeLLDB from GitHub"]
    fn install_codelldb_downloads_the_adapter() {
        let version = install_codelldb().unwrap();
        println!("installed CodeLLDB {version} at {:?}", codelldb_exe());
        assert!(codelldb_exe().is_some());
    }

    /// Downloads js-debug like Alt → d → i: `cargo test -p wyven-app -- --ignored install_js_debug`
    #[test]
    #[ignore = "downloads js-debug from GitHub"]
    fn install_js_debug_downloads_the_server() {
        let version = install_js_debug().unwrap();
        println!("installed js-debug {version} at {:?}", js_debug_server());
        assert!(js_debug_server().is_some());
    }
}
