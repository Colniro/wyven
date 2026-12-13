//! Build, test, run and clean the project, like Visual Studio's Build menu: finds the tool
//! (`dotnet` for .sln/.csproj, `cargo` for Cargo.toml, `npm` for package.json), runs it in the
//! background and reads its output line by line. Errors and warnings in the output (MSBuild,
//! TypeScript and Rust formats) become entries of the Problems panel.
//!
//! "Run" starts in a terminal instead (programs may want input).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;

use crate::problems::Problem;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Build,
    Test,
    Run,
    Clean,
}

impl TaskKind {
    pub fn verb(self) -> &'static str {
        match self {
            TaskKind::Build => "Build",
            TaskKind::Test => "Test",
            TaskKind::Run => "Run",
            TaskKind::Clean => "Clean",
        }
    }

    fn running(self) -> &'static str {
        match self {
            TaskKind::Build => "Building",
            TaskKind::Test => "Testing",
            TaskKind::Run => "Running",
            TaskKind::Clean => "Cleaning",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Dotnet,
    Cargo,
    /// package.json: npm, or pnpm / yarn / bun when their lock file is there.
    Npm,
    Go,
    Python,
    Maven,
    Gradle,
}

/// The build tool of a project and the file or folder it works on.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub kind: ToolKind,
    /// The .sln/.csproj file, or the project folder.
    pub target: PathBuf,
}

/// The scripts of a package.json.
fn npm_scripts(dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(dir.join("package.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
    v["scripts"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default()
}

/// The package manager of a Node project, by its lock file.
fn node_pm(dir: &Path) -> &'static str {
    if dir.join("pnpm-lock.yaml").is_file() {
        "pnpm"
    } else if dir.join("yarn.lock").is_file() {
        "yarn"
    } else if dir.join("bun.lockb").is_file() || dir.join("bun.lock").is_file() {
        "bun"
    } else {
        "npm"
    }
}

/// The Python of a project: its virtual environment if it has one.
pub fn python_exe(dir: &Path) -> String {
    for venv in [".venv", "venv", "env"] {
        let exe = if cfg!(windows) { dir.join(venv).join("Scripts").join("python.exe") } else { dir.join(venv).join("bin").join("python") };
        if exe.is_file() {
            return exe.to_string_lossy().into_owned();
        }
    }
    if cfg!(windows) { "python".into() } else { "python3".into() }
}

/// The start file of a Python project.
fn python_entry(dir: &Path) -> Option<&'static str> {
    ["main.py", "app.py", "manage.py", "run.py", "__main__.py"].into_iter().find(|f| dir.join(f).is_file())
}

/// Windows needs the `.cmd` shim to start npm-style tools without a shell.
fn shim(program: &str) -> String {
    if cfg!(windows) { format!("{program}.cmd") } else { program.to_string() }
}

impl Tool {
    /// The folder relative paths in the output refer to.
    pub fn dir(&self) -> &Path {
        if self.target.is_file() { self.target.parent().unwrap_or(&self.target) } else { &self.target }
    }

    /// Program and arguments for a task (`None`: the tool has no such task).
    pub fn command(&self, task: TaskKind) -> Option<(String, Vec<String>)> {
        let t = self.target.to_string_lossy().into_owned();
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let (program, args) = match self.kind {
            ToolKind::Dotnet => (
                "dotnet".to_string(),
                match task {
                    TaskKind::Build => v(&["build", &t, "-nologo"]),
                    TaskKind::Test => v(&["test", &t, "-nologo"]),
                    TaskKind::Clean => v(&["clean", &t, "-nologo"]),
                    TaskKind::Run if t.ends_with(".sln") || t.ends_with(".slnx") => v(&["run"]),
                    TaskKind::Run => v(&["run", "--project", &t]),
                },
            ),
            ToolKind::Cargo => (
                "cargo".to_string(),
                match task {
                    TaskKind::Build => v(&["build", "--message-format=short"]),
                    TaskKind::Test => v(&["test", "--message-format=short"]),
                    TaskKind::Run => v(&["run"]),
                    TaskKind::Clean => v(&["clean"]),
                },
            ),
            ToolKind::Npm => {
                let scripts = npm_scripts(self.dir());
                let has = |n: &str| scripts.iter().any(|s| s == n);
                let script = match task {
                    TaskKind::Build => has("build").then_some("build"),
                    TaskKind::Test => has("test").then_some("test"),
                    // Vite / Next / React: `dev`; Create React App and plain Node: `start`.
                    TaskKind::Run => ["dev", "start", "serve"].into_iter().find(|n| has(n)),
                    TaskKind::Clean => None,
                }?;
                (shim(node_pm(self.dir())), v(&["run", script]))
            }
            ToolKind::Go => (
                "go".to_string(),
                match task {
                    TaskKind::Build => v(&["build", "./..."]),
                    TaskKind::Test => v(&["test", "./..."]),
                    TaskKind::Run => v(&["run", "."]),
                    TaskKind::Clean => v(&["clean"]),
                },
            ),
            ToolKind::Python => (
                python_exe(self.dir()),
                match task {
                    TaskKind::Test => v(&["-m", "pytest"]),
                    TaskKind::Run => match python_entry(self.dir())? {
                        "manage.py" => v(&["manage.py", "runserver"]),
                        entry => v(&[entry]),
                    },
                    TaskKind::Build | TaskKind::Clean => return None,
                },
            ),
            ToolKind::Maven => (
                shim("mvn"),
                match task {
                    TaskKind::Build => v(&["-q", "compile"]),
                    TaskKind::Test => v(&["test"]),
                    TaskKind::Clean => v(&["clean"]),
                    TaskKind::Run => return None,
                },
            ),
            ToolKind::Gradle => {
                let wrapper = self.dir().join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" });
                let program = if wrapper.is_file() { wrapper.to_string_lossy().into_owned() } else { shim("gradle") };
                let task = match task {
                    TaskKind::Build => "build",
                    TaskKind::Test => "test",
                    TaskKind::Run => "run",
                    TaskKind::Clean => "clean",
                };
                (program, v(&[task, "--console=plain"]))
            }
        };
        Some((program, args))
    }

    /// What Run does for this project (`None`: nothing to run).
    pub fn run_plan(&self) -> Option<RunPlan> {
        let (program, args) = self.command(TaskKind::Run)?;
        let program = program.trim_end_matches(".cmd").to_string();
        let label = match self.kind {
            ToolKind::Npm => format!("{program} {}", args.join(" ")),
            ToolKind::Python => format!("Run {}", args.first().cloned().unwrap_or_default()),
            _ => format!("Run the project ({})", Path::new(&program).file_stem().map_or(program.clone(), |s| s.to_string_lossy().into_owned())),
        };
        Some(RunPlan::Terminal { dir: self.dir().to_path_buf(), steps: vec![Step::new(program, args)], label })
    }
}

/// Finds the build tool for a project folder (also one folder level deeper).
pub fn detect(root: &Path) -> Option<Tool> {
    fn in_dir(dir: &Path) -> Option<Tool> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
        files.sort();
        let ext = |p: &PathBuf, e: &str| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
        if let Some(sln) = files.iter().find(|p| ext(p, "sln") || ext(p, "slnx")) {
            return Some(Tool { kind: ToolKind::Dotnet, target: sln.clone() });
        }
        if let Some(proj) = files.iter().find(|p| ext(p, "csproj") || ext(p, "fsproj") || ext(p, "vbproj")) {
            return Some(Tool { kind: ToolKind::Dotnet, target: proj.clone() });
        }
        let named = |n: &str| files.iter().any(|p| p.file_name().is_some_and(|f| f == n));
        let kind = if named("Cargo.toml") {
            ToolKind::Cargo
        } else if named("package.json") {
            ToolKind::Npm
        } else if named("go.mod") {
            ToolKind::Go
        } else if named("pom.xml") {
            ToolKind::Maven
        } else if named("build.gradle") || named("build.gradle.kts") {
            ToolKind::Gradle
        } else if ["pyproject.toml", "requirements.txt", "setup.py", "Pipfile", "manage.py"].iter().any(|n| named(n)) {
            ToolKind::Python
        } else {
            return None;
        };
        Some(Tool { kind, target: dir.to_path_buf() })
    }
    if let Some(t) = in_dir(root) {
        return Some(t);
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .collect();
    dirs.sort();
    dirs.iter().find_map(|d| in_dir(d))
}

/// The shell of the terminal a run line is typed into.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    PowerShell,
    Cmd,
    Posix,
}

impl Shell {
    pub fn of(program: &str) -> Self {
        let name = Path::new(program).file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        match name.as_str() {
            "pwsh" | "powershell" => Shell::PowerShell,
            "cmd" => Shell::Cmd,
            _ => Shell::Posix,
        }
    }

    fn quote(self, s: &str) -> String {
        let plain = !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./\\:=+,@".contains(c));
        if plain { s.to_string() } else if self == Shell::PowerShell { format!("'{}'", s.replace('\'', "''")) } else { format!("\"{s}\"") }
    }

    /// Runs the second command only if the first one succeeded.
    fn and(self) -> &'static str {
        if self == Shell::PowerShell { "; if ($?) { " } else { " && " }
    }
}

/// One command of a run line.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub program: String,
    pub args: Vec<String>,
    /// The program was just built in the folder (`.\app.exe`).
    pub local: bool,
}

impl Step {
    fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self { program: program.into(), args, local: false }
    }

    fn line(&self, shell: Shell) -> String {
        let program = if self.local {
            match shell {
                Shell::PowerShell | Shell::Cmd => format!(".\\{}", self.program),
                Shell::Posix => format!("./{}", self.program),
            }
        } else {
            self.program.clone()
        };
        let mut out = shell.quote(&program);
        // PowerShell runs a quoted program only with `&`.
        if shell == Shell::PowerShell && (out.starts_with('\'') || self.local) {
            out = format!("& {out}");
        }
        for a in &self.args {
            out.push(' ');
            out.push_str(&shell.quote(a));
        }
        out
    }
}

/// What the ▶ button does.
#[derive(Debug, Clone, PartialEq)]
pub enum RunPlan {
    /// Commands typed into a new terminal, the next one only if the one before succeeded.
    Terminal { dir: PathBuf, steps: Vec<Step>, label: String },
    /// A web page opened in the browser.
    Browser { path: PathBuf, label: String },
}

impl RunPlan {
    /// For the tooltip.
    pub fn label(&self) -> &str {
        match self {
            RunPlan::Terminal { label, .. } | RunPlan::Browser { label, .. } => label,
        }
    }

    /// The line to type into a terminal.
    pub fn terminal_line(&self, shell: Shell) -> Option<String> {
        let RunPlan::Terminal { dir, steps, .. } = self else { return None };
        let cd = match shell {
            Shell::Cmd => format!("cd /d {}", shell.quote(&dir.to_string_lossy())),
            _ => format!("cd {}", shell.quote(&dir.to_string_lossy())),
        };
        let mut line = cd;
        let mut close = 0;
        for (i, step) in steps.iter().enumerate() {
            if i == 0 {
                line.push_str(if shell == Shell::PowerShell { "; " } else { " && " });
            } else {
                line.push_str(shell.and());
                close += usize::from(shell == Shell::PowerShell);
            }
            line.push_str(&step.line(shell));
        }
        line.push_str(&" }".repeat(close));
        Some(line)
    }
}

fn on_path<'a>(names: &[&'a str]) -> Option<&'a str> {
    let path = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let found = names.iter().find(|n| {
        let exe = if cfg!(windows) { format!("{n}.exe") } else { n.to_string() };
        dirs.iter().any(|d| d.join(&exe).is_file())
    })?;
    Some(*found)
}

/// Runs a single file by its language (`None`: not a file to run on its own).
pub fn file_plan(file: &Path) -> Option<RunPlan> {
    let ext = file.extension()?.to_str()?.to_ascii_lowercase();
    let dir = file.parent()?.to_path_buf();
    let name = file.file_name()?.to_string_lossy().into_owned();
    let stem = file.file_stem()?.to_string_lossy().into_owned();
    let label = format!("Run {name}");
    let one = |program: String, args: Vec<String>| Some(RunPlan::Terminal { dir: dir.clone(), steps: vec![Step::new(program, args)], label: label.clone() });
    match ext.as_str() {
        "html" | "htm" => Some(RunPlan::Browser { path: file.to_path_buf(), label: format!("Open {name} in the browser") }),
        "py" | "pyw" => one(python_exe(&dir), vec![name.clone()]),
        "js" | "mjs" | "cjs" => one("node".into(), vec![name.clone()]),
        "ts" | "mts" => one(shim("npx").trim_end_matches(".cmd").into(), vec!["tsx".into(), name.clone()]),
        "go" => one("go".into(), vec!["run".into(), name.clone()]),
        // Java 11+ runs a source file directly.
        "java" => one("java".into(), vec![name.clone()]),
        "php" => one("php".into(), vec![name.clone()]),
        "rb" => one("ruby".into(), vec![name.clone()]),
        "sh" | "bash" => one("bash".into(), vec![name.clone()]),
        "ps1" => one("powershell".into(), vec!["-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), name.clone()]),
        "bat" | "cmd" => one("cmd".into(), vec!["/c".into(), name.clone()]),
        "c" | "cpp" | "cc" | "cxx" => {
            let cpp = ext != "c";
            let compiler = if cpp { on_path(&["g++", "clang++"]) } else { on_path(&["gcc", "clang"]) }.unwrap_or(if cpp { "g++" } else { "gcc" });
            let exe = if cfg!(windows) { format!("{stem}.exe") } else { stem.clone() };
            let compile = Step::new(compiler, vec![name.clone(), "-o".into(), exe.clone()]);
            let run = Step { program: exe, args: Vec::new(), local: true };
            Some(RunPlan::Terminal { dir, steps: vec![compile, run], label: format!("Compile and run {name}") })
        }
        _ => None,
    }
}

/// What ▶ runs: a script file on its own (Python, PHP, shell …), a web page in the browser, the
/// project of the folder, else the open file if it can run alone.
pub fn run_plan(root: Option<&Path>, file: Option<&Path>) -> Option<RunPlan> {
    let ext = file.and_then(|f| f.extension()).and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let file_run = file.and_then(file_plan);
    let project = root.and_then(detect);
    let script = matches!(ext.as_str(), "py" | "pyw" | "php" | "rb" | "sh" | "bash" | "ps1" | "bat" | "cmd");
    if script && file_run.is_some() {
        return file_run;
    }
    // A web page in a Node project is served by its dev server.
    let node = project.as_ref().is_some_and(|p| p.kind == ToolKind::Npm);
    if matches!(ext.as_str(), "html" | "htm") && !node {
        return file_run;
    }
    project.and_then(|p| p.run_plan()).or(file_run)
}

/// What the background task reports.
pub enum TaskMsg {
    Line(String),
    /// Finished: exit code (None: killed or did not start) and the reason it did not start.
    Done(Option<i32>, Option<String>),
}

/// Runs one task at a time in the background.
pub struct TaskRunner {
    tx: Sender<TaskMsg>,
    rx: Receiver<TaskMsg>,
    child: Option<Arc<Mutex<Child>>>,
    /// The running task, its tool and when it started.
    pub running: Option<(TaskKind, Tool, Instant)>,
    /// The last finished task: kind, success, duration.
    pub last: Option<(TaskKind, bool, Duration)>,
}

impl Default for TaskRunner {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx, child: None, running: None, last: None }
    }
}

impl TaskRunner {
    pub fn status(&self) -> Option<String> {
        self.running.as_ref().map(|(k, _, t)| format!("{} … {:.0} s", k.running(), t.elapsed().as_secs_f32()))
    }

    /// Starts a task; `wake` is called when output arrives.
    pub fn start(&mut self, tool: &Tool, task: TaskKind, wake: Arc<dyn Fn() + Send + Sync>) -> Result<(), String> {
        self.stop();
        let (program, args) = tool.command(task).ok_or_else(|| format!("{} is not available for this project", task.verb()))?;
        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .current_dir(tool.dir())
            .env("NO_COLOR", "1")
            .env("DOTNET_CLI_UI_LANGUAGE", "en")
            .env("CARGO_TERM_COLOR", "never")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("{program} does not start: {e}"))?;
        let streams: Vec<Box<dyn std::io::Read + Send>> = [
            child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
            child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        .collect();
        let child = Arc::new(Mutex::new(child));
        let readers: Vec<_> = streams
            .into_iter()
            .map(|s| {
                let (tx, wake) = (self.tx.clone(), wake.clone());
                std::thread::spawn(move || {
                    for line in BufReader::new(s).split(b'\n').map_while(Result::ok) {
                        let line = String::from_utf8_lossy(&line).trim_end_matches('\r').to_string();
                        if tx.send(TaskMsg::Line(line)).is_err() {
                            return;
                        }
                        wake();
                    }
                })
            })
            .collect();
        let (tx, waiter) = (self.tx.clone(), child.clone());
        std::thread::spawn(move || {
            for r in readers {
                let _ = r.join();
            }
            let code = waiter.lock().ok().and_then(|mut c| c.wait().ok()).and_then(|s| s.code());
            let _ = tx.send(TaskMsg::Done(code, None));
            wake();
        });
        self.child = Some(child);
        self.running = Some((task, tool.clone(), Instant::now()));
        Ok(())
    }

    /// Ends the running task.
    pub fn stop(&mut self) {
        if let Some(c) = self.child.take()
            && let Ok(mut c) = c.lock()
        {
            let _ = c.kill();
        }
    }

    pub fn poll(&mut self) -> Vec<TaskMsg> {
        let msgs: Vec<TaskMsg> = self.rx.try_iter().collect();
        for m in &msgs {
            if let TaskMsg::Done(code, _) = m
                && let Some((kind, _, started)) = self.running.take()
            {
                self.child = None;
                self.last = Some((kind, *code == Some(0), started.elapsed()));
            }
        }
        msgs
    }
}

fn patterns() -> &'static [Regex; 3] {
    static P: std::sync::OnceLock<[Regex; 3]> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        [
            // MSBuild / C# / TypeScript (tsc --pretty false): file(line,col): error CODE: message [project]
            Regex::new(r"^\s*(?P<file>.+?)\((?P<line>\d+),(?P<col>\d+)(?:,\d+,\d+)?\)\s*:\s*(?P<sev>error|warning)\s*(?P<code>[A-Za-z]*\d+)?\s*:\s*(?P<msg>.*?)(?:\s+\[[^\]]+\])?\s*$").unwrap(),
            // Rust (--message-format=short): file:line:col: error[CODE]: message
            Regex::new(r"^(?P<file>(?:[A-Za-z]:)?[^:]+):(?P<line>\d+):(?P<col>\d+): (?P<sev>error|warning)(?:\[(?P<code>\w+)\])?: (?P<msg>.*)$").unwrap(),
            // TypeScript (pretty): file:line:col - error TS1234: message
            Regex::new(r"^(?P<file>(?:[A-Za-z]:)?[^:]+):(?P<line>\d+):(?P<col>\d+) - (?P<sev>error|warning) (?P<code>\w+): (?P<msg>.*)$").unwrap(),
        ]
    })
}

/// Removes terminal color codes.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for d in chars.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// An error or warning in a line of build output; relative paths count from `dir`.
pub fn parse_line(line: &str, dir: &Path) -> Option<Problem> {
    let line = strip_ansi(line);
    let c = patterns().iter().find_map(|r| r.captures(&line))?;
    let file = c["file"].trim();
    let path = Path::new(file);
    let path = if path.is_absolute() { path.to_path_buf() } else { dir.join(path) };
    let code = c.name("code").map_or("", |m| m.as_str());
    let msg = c["msg"].trim();
    Some(Problem {
        path,
        line: c["line"].parse::<usize>().ok()?.saturating_sub(1),
        col: c["col"].parse::<usize>().ok()?.saturating_sub(1),
        severity: if &c["sev"] == "error" { 1 } else { 2 },
        message: if code.is_empty() { msg.to_string() } else { format!("{code}: {msg}") },
        from_build: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msbuild_rust_and_typescript_lines() {
        let dir = Path::new(r"C:\proj");
        let p = parse_line(r"C:\proj\Program.cs(12,5): error CS0103: The name 'x' does not exist in the current context [C:\proj\App.csproj]", dir).unwrap();
        assert_eq!((p.line, p.col, p.severity), (11, 4, 1));
        assert_eq!(p.message, "CS0103: The name 'x' does not exist in the current context");
        assert_eq!(p.path, Path::new(r"C:\proj\Program.cs"));
        let r = parse_line("src\\main.rs:3:9: warning: unused variable: `a`", dir).unwrap();
        assert_eq!((r.line, r.col, r.severity), (2, 8, 2));
        assert_eq!(r.path, dir.join("src\\main.rs"));
        let e = parse_line("src/lib.rs:10:1: error[E0425]: cannot find value `y` in this scope", dir).unwrap();
        assert_eq!(e.message, "E0425: cannot find value `y` in this scope");
        let t = parse_line("src/app.ts:4:7 - error TS2304: Cannot find name 'foo'.", dir).unwrap();
        assert_eq!((t.line, t.message.as_str()), (3, "TS2304: Cannot find name 'foo'."));
        let t2 = parse_line("\u{1b}[96msrc/app.ts\u{1b}[0m(4,7): error TS2304: Cannot find name 'foo'.", dir).unwrap();
        assert_eq!(t2.line, 3);
        assert!(parse_line("Build succeeded.", dir).is_none());
        assert!(parse_line("    0 Warning(s)", dir).is_none());
    }

    #[test]
    fn tools_are_found_and_commands_built() {
        let base = std::env::temp_dir().join(format!("wyven-tasks-{}", std::process::id()));
        let sub = base.join("App");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("App.csproj"), "<Project/>").unwrap();
        let t = detect(&base).unwrap();
        assert_eq!(t.kind, ToolKind::Dotnet);
        assert_eq!(t.dir(), sub.as_path());
        let (p, a) = t.command(TaskKind::Build).unwrap();
        assert_eq!(p, "dotnet");
        assert_eq!(a[0], "build");
        let line = t.run_plan().unwrap().terminal_line(Shell::PowerShell).unwrap();
        assert!(line.contains("dotnet run --project"), "{line}");
        std::fs::write(base.join("Cargo.toml"), "").unwrap();
        assert_eq!(detect(&base).unwrap().kind, ToolKind::Cargo);
        assert!(Tool { kind: ToolKind::Npm, target: base.clone() }.command(TaskKind::Clean).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn run_plans_by_project_and_file() {
        let base = std::env::temp_dir().join(format!("wyven-run-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        // Nothing to run: no project, a text file.
        assert!(run_plan(Some(&base), Some(&base.join("notes.txt"))).is_none());
        assert!(run_plan(Some(&base), None).is_none());
        // A Python script runs on its own.
        let py = run_plan(Some(&base), Some(&base.join("hello world.py"))).unwrap();
        let line = py.terminal_line(Shell::PowerShell).unwrap();
        assert!(line.ends_with("'hello world.py'"), "{line}");
        // A web page opens in the browser.
        assert!(matches!(run_plan(Some(&base), Some(&base.join("index.html"))), Some(RunPlan::Browser { .. })));
        // C: compile, then run if that worked.
        let c = file_plan(&base.join("main.c")).unwrap();
        assert!(c.terminal_line(Shell::PowerShell).unwrap().contains("; if ($?) { & .\\main"));
        assert!(c.terminal_line(Shell::Cmd).unwrap().contains(" && .\\main"));
        // A Vite project: `npm run dev`, also with a web page open; no build script, no build.
        std::fs::write(base.join("package.json"), r#"{"scripts":{"dev":"vite","lint":"eslint ."}}"#).unwrap();
        let vite = run_plan(Some(&base), Some(&base.join("index.html"))).unwrap();
        assert!(vite.terminal_line(Shell::Posix).unwrap().ends_with("npm run dev"));
        assert!(detect(&base).unwrap().command(TaskKind::Build).is_none());
        // No run script: nothing to run in the project, but a JS file still runs with node.
        std::fs::write(base.join("package.json"), r#"{"scripts":{"build":"tsc"}}"#).unwrap();
        assert!(run_plan(Some(&base), None).is_none());
        assert!(run_plan(Some(&base), Some(&base.join("a.js"))).unwrap().terminal_line(Shell::Posix).unwrap().ends_with("node a.js"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
