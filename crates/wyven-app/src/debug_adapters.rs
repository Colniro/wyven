//! Debug adapters for scripts: Python (debugpy) and Node.js (js-debug).
//!
//! - **debugpy** (MIT) runs as `python -m debugpy.adapter` over stdio: installed with pip, or the
//!   copy in VS Code's Python Debugger extension.
//! - **js-debug** (MIT, VS Code's JavaScript debugger) runs as a DAP server on a TCP port
//!   (`node dapDebugServer.js <port>`). For every program it starts a child session that the
//!   client has to open as a second connection (`startDebugging`). Wyven downloads the
//!   standalone server from GitHub into `%APPDATA%\Wyven\js-debug` (Alt → d → i).
//!
//! Both start the program through `runInTerminal` in a console window of its own, so it can read
//! input, like the .NET programs.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use wyven_dap::{json, Value};

/// Which adapter a file is debugged with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    Python,
    Node,
}

impl ScriptKind {
    pub fn for_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "py" | "pyw" => Some(Self::Python),
            "js" | "mjs" | "cjs" => Some(Self::Node),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Python => "Python",
            Self::Node => "Node.js",
        }
    }

    /// `adapterID` for `initialize`.
    pub fn adapter_id(self) -> &'static str {
        match self {
            Self::Python => "debugpy",
            Self::Node => "pwa-node",
        }
    }

    /// Exception breakpoints: stop on exceptions nobody catches.
    pub fn exception_filters(self) -> Value {
        json!(["uncaught"])
    }

    /// The console window stays open at the end (debugpy does that by itself).
    pub fn pause_at_exit(self) -> bool {
        self == Self::Node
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

/// Connects to js-debug, waiting a little until it listens.
pub fn connect_when_ready(addr: &str, sink: impl Fn(wyven_dap::Incoming) + Send + Clone + 'static) -> Result<wyven_dap::Client, String> {
    let mut last = String::new();
    for _ in 0..100 {
        match wyven_dap::Client::connect(addr, sink.clone()) {
            Ok(c) => return Ok(c),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(format!("js-debug does not answer on {addr}: {last}"))
}

/// Downloads the newest js-debug DAP server from GitHub and unpacks it (blocking: call it on
/// another thread). Returns its version.
pub fn install_js_debug() -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(120))).build().into();
    let api = "https://api.github.com/repos/microsoft/vscode-js-debug/releases/latest";
    let text = agent
        .get(api)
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
        .and_then(|a| a.iter().find(|x| x["name"].as_str().is_some_and(|n| n.starts_with("js-debug-dap-") && n.ends_with(".tar.gz"))))
        .ok_or("No js-debug-dap download in the newest release")?;
    let url = asset["browser_download_url"].as_str().ok_or("no download address")?;
    let bytes = agent
        .get(url)
        .header("User-Agent", "Wyven")
        .call()
        .map_err(|e| format!("{url}: {e}"))?
        .into_body()
        .with_config()
        .limit(200 << 20)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    let dir = js_debug_dir().ok_or("no config folder")?;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let archive = dir.join("js-debug.tar.gz");
    std::fs::write(&archive, bytes).map_err(|e| e.to_string())?;
    // tar comes with Windows 10 and later.
    let mut tar = Command::new("tar");
    tar.arg("-xzf").arg(&archive).arg("-C").arg(&dir);
    hidden(&mut tar);
    let out = tar.output().map_err(|e| format!("tar: {e}"))?;
    let _ = std::fs::remove_file(&archive);
    if !out.status.success() {
        return Err(format!("Unpacking failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    js_debug_server().ok_or("dapDebugServer.js missing after unpacking")?;
    Ok(release["tag_name"].as_str().unwrap_or("").to_string())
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
