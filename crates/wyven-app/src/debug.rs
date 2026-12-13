//! Debugging .NET programs with netcoredbg, Python with debugpy and Node.js with js-debug
//! (those two are in `debug_adapters.rs`; F5 on a .py or .js file uses them).
//!
//! F5 builds the project (`dotnet build`), asks MSBuild for the built `.dll`, starts it with
//! `dotnet` in its own console window and attaches netcoredbg. A tiny startup hook
//! (`DOTNET_STARTUP_HOOKS`) makes the program wait until the debugger is attached, so
//! breakpoints early in `Main` are hit, and keeps the window open at the end.
//! netcoredbg's own `launch` cannot do this: it always redirects the program's console.
//!
//! The debug panel in the sidebar shows variables, watch expressions, the call stack and all
//! breakpoints. Building and the adapter run on other threads; results arrive through a
//! channel and a wake-up of the event loop.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use wyven_dap::{find_netcoredbg, json, Client, Incoming, Value};
use wyven_render::{Attrs, Buffer, Family, FontSystem, Metrics, Quad, Rgba, Shaping, TextBlock, Wrap};

use crate::debug_adapters::{self as da, ScriptKind};
use crate::editor::{FontMetrics, Rect};
use crate::theme::Theme;

/// Debug commands (F5, F9, F10, F11 and the leader group Alt → d).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugCmd {
    /// F5: start, or continue when paused.
    StartOrContinue,
    /// Shift+F5.
    Stop,
    /// F10.
    StepOver,
    /// F11.
    StepInto,
    /// Shift+F11.
    StepOut,
    /// Ctrl+F5.
    RunWithoutDebugging,
    /// F9.
    ToggleBreakpoint,
    ShowPanel,
    AddWatch,
    Attach,
    /// Installs the debugger for the open file's language (debugpy, js-debug, CodeLLDB, Delve).
    InstallAdapter,
    /// A breakpoint that stops only when a condition holds (Alt → d → c).
    ConditionalBreakpoint,
    /// A breakpoint that writes a message instead of stopping (Alt → d → l).
    Logpoint,
}

/// A breakpoint: 0-based line, and optionally a condition (`i > 5`) or a log message
/// (`i is {i}`: a logpoint, which does not stop).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bp {
    pub line: usize,
    pub condition: Option<String>,
    pub log: Option<String>,
}

impl Bp {
    pub fn at(line: usize) -> Self {
        Self { line, ..Self::default() }
    }

    /// The gutter and panel mark: ● plain, ◉ conditional, ◆ logpoint.
    pub fn mark(&self) -> &'static str {
        if self.log.is_some() {
            "\u{25c6}"
        } else if self.condition.is_some() {
            "\u{25c9}"
        } else {
            "\u{25cf}"
        }
    }

    /// The breakpoint for `setBreakpoints`.
    pub fn to_dap(&self) -> Value {
        let mut b = json!({ "line": self.line + 1 });
        if let Some(c) = &self.condition {
            b["condition"] = json!(c);
        }
        if let Some(m) = &self.log {
            b["logMessage"] = json!(m);
        }
        b
    }
}

/// Breakpoints by file.
pub type Breakpoints = BTreeMap<PathBuf, Vec<Bp>>;

const HOOK_PROJECT: &str = r#"<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>netstandard2.1</TargetFramework>
    <AssemblyName>WyvenDebugHook</AssemblyName>
    <Nullable>disable</Nullable>
  </PropertyGroup>
</Project>
"#;

const HOOK_SOURCE: &str = r#"// Loaded by the .NET runtime (DOTNET_STARTUP_HOOKS) before Main. Wyven starts the program
// in its own console window. When debugging (WYVEN_DEBUG_WAIT=1) wait for the debugger to
// attach (at most 30 s); always keep the window open when the program ends.
using System;
using System.Diagnostics;
using System.Threading;

internal class StartupHook
{
    public static void Initialize()
    {
        var watch = Stopwatch.StartNew();
        var wait = Environment.GetEnvironmentVariable("WYVEN_DEBUG_WAIT") == "1";
        while (wait && !Debugger.IsAttached && watch.ElapsedMilliseconds < 30000)
        {
            Thread.Sleep(20);
        }
        AppDomain.CurrentDomain.ProcessExit += (s, e) =>
        {
            try
            {
                Console.WriteLine();
                Console.Write("[Wyven] Program ended. Press any key to close this window.");
                Console.ReadKey(true);
            }
            catch { }
        };
    }
}
"#;

/// What to start: the built program and where.
struct Launch {
    dll: PathBuf,
    project_dir: PathBuf,
    hook: PathBuf,
}

enum Msg {
    Built(Result<Launch, String>),
    /// A script's adapter is running (or why not).
    Prepared(Result<Prepared, String>),
    /// An adapter installed (the message to show).
    Installed(String),
    /// A message from the adapter connection with this id.
    Dap(u64, Incoming),
}

/// A started script adapter.
struct Prepared {
    id: u64,
    client: Client,
    /// js-debug's server process and address.
    server: Option<(Child, String)>,
    launch: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Building,
    Starting,
    Running,
    Stopped,
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    /// 0-based.
    pub line: usize,
}

#[derive(Debug, Clone)]
struct Var {
    name: String,
    value: String,
    reference: i64,
    depth: usize,
    expanded: bool,
}

#[derive(Debug, Clone)]
struct Watch {
    expr: String,
    value: String,
}

/// What a pending request's response is for.
enum Pending {
    StackTrace,
    Scopes,
    /// Children go after `after` (index in `vars`), or replace the list if None.
    Variables { after: Option<usize>, depth: usize },
    Watch(usize),
    Hover { x: f32, y: f32, expr: String },
    Ignore,
}

/// What the app should do after debugger events.
pub enum DebugAction {
    /// Show the current line (0-based) of the stopped program.
    ShowLocation(PathBuf, usize),
    ClearLocation,
    Message(String),
    Hover { text: String, x: f32, y: f32 },
    /// The session ended.
    Ended,
    /// Text from the program or a logpoint (for Problems → Output).
    Output(String),
}

/// Rows of the panel.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    Header(String),
    Info(String),
    Var(usize),
    Watch(usize),
    Frame(usize),
    Breakpoint(PathBuf, Bp),
}

/// What the app should do after input in the panel.
pub enum PanelAction {
    None,
    Close,
    Jump(PathBuf, usize),
    RemoveBreakpoint(PathBuf, usize),
}

pub struct Debugger {
    pub phase: Phase,
    client: Option<Client>,
    child: Option<Child>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    pending: HashMap<i64, Pending>,
    thread: i64,
    pub frames: Vec<Frame>,
    frame: usize,
    vars: Vec<Var>,
    watches: Vec<Watch>,
    /// Breakpoints to send once the adapter is ready (and kept in sync after that).
    breakpoints: Breakpoints,
    configured: bool,
    stop_reason: String,
    exit_code: Option<i64>,
    /// Process the adapter attaches to (the program started by F5, or one picked by the user).
    attach_pid: Option<u32>,
    /// Ctrl+F5: build and start, but without the debugger.
    run_only: bool,
    /// The connection requests go to, by id (messages of older connections are dropped).
    client_id: u64,
    next_id: u64,
    /// js-debug: the first connection, which starts child sessions for the program.
    parent: Option<(u64, Client)>,
    /// js-debug's server process and address.
    server: Option<(Child, String)>,
    /// Debugging a script (Python, Node) instead of a .NET program.
    script: Option<ScriptKind>,
    /// Sent after `initialize`: `launch` with these arguments (else `attach` to `attach_pid`).
    launch_args: Option<(String, Value)>,
    // Panel.
    area: Rect,
    font: FontMetrics,
    family: String,
    buffer: Buffer,
    rows: Vec<Row>,
    selected: usize,
    scroll: usize,
    list_y: f32,
    /// Shaped lines after wrapping: (logical line, top) – a long row takes several.
    runs: Vec<(usize, f32)>,
    /// Fingerprint of the shaped text (skip shaping when unchanged).
    shaped_key: u64,
}

/// Logical lines above the rows (status and key help).
const HEADER_LINES: usize = 3;

impl Debugger {
    pub fn new(fs: &mut FontSystem, font: FontMetrics, family: String) -> Self {
        let mut buffer = Buffer::new(fs, Metrics::new(font.size, font.line_h));
        // Long lines continue below instead of being cut off at the panel edge.
        buffer.set_wrap(Wrap::WordOrGlyph);
        let (tx, rx) = mpsc::channel();
        Self {
            runs: Vec::new(),
            shaped_key: 0,
            phase: Phase::Idle,
            client: None,
            child: None,
            tx,
            rx,
            wake: None,
            pending: HashMap::new(),
            thread: 0,
            frames: Vec::new(),
            frame: 0,
            vars: Vec::new(),
            watches: Vec::new(),
            breakpoints: Breakpoints::new(),
            configured: false,
            stop_reason: String::new(),
            exit_code: None,
            attach_pid: None,
            run_only: false,
            client_id: 0,
            next_id: 1,
            parent: None,
            server: None,
            script: None,
            launch_args: None,
            area: Rect::default(),
            font,
            family,
            buffer,
            rows: Vec::new(),
            selected: 0,
            scroll: 0,
            list_y: 0.0,
        }
    }

    pub fn set_wake(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.wake = Some(Arc::new(wake));
    }

    pub fn active(&self) -> bool {
        self.phase != Phase::Idle
    }

    pub fn status_text(&self) -> String {
        match self.phase {
            Phase::Idle => match self.exit_code {
                Some(c) => format!("not running (last exit code {c})"),
                None => "not running".into(),
            },
            Phase::Building if self.script.is_some() => "starting the debugger …".into(),
            Phase::Building => "building …".into(),
            Phase::Starting => "starting …".into(),
            Phase::Running => "running".into(),
            Phase::Stopped => {
                let at = self.frames.first().map_or(String::new(), |f| format!(" in {}", f.name));
                format!("paused ({}){at}", self.stop_reason)
            }
        }
    }

    // ----- session -----

    /// F5: builds `project` and starts it under the debugger.
    pub fn start(&mut self, project: PathBuf, breakpoints: Breakpoints) {
        self.build_and_run(project, breakpoints, false);
    }

    /// Ctrl+F5: builds `project` and starts it in its own window, without the debugger.
    pub fn run_without_debugging(&mut self, project: PathBuf) {
        self.build_and_run(project, Breakpoints::new(), true);
    }

    fn build_and_run(&mut self, project: PathBuf, breakpoints: Breakpoints, run_only: bool) {
        if self.active() {
            return;
        }
        self.run_only = run_only;
        self.breakpoints = breakpoints;
        self.phase = Phase::Building;
        self.exit_code = None;
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::Builder::new()
            .name("debug-build".into())
            .spawn(move || {
                let result = build(&project);
                let _ = tx.send(Msg::Built(result));
                if let Some(w) = wake {
                    w();
                }
            })
            .ok();
    }

    /// Alt → d → a: attaches to a running .NET process (e.g. a Godot game).
    pub fn attach(&mut self, pid: u32, breakpoints: Breakpoints) -> Result<(), String> {
        if self.active() {
            return Err("A debug session is already running".into());
        }
        self.breakpoints = breakpoints;
        self.exit_code = None;
        self.spawn_adapter(Path::new("."))?;
        self.phase = Phase::Starting;
        self.attach_pid = Some(pid);
        Ok(())
    }

    fn spawn_adapter(&mut self, cwd: &Path) -> Result<(), String> {
        let exe = find_netcoredbg().map_err(|searched| {
            let list: Vec<String> = searched.iter().map(|p| p.display().to_string()).collect();
            format!("netcoredbg not found (searched: {})", list.join(", "))
        })?;
        let id = self.new_id();
        let client = Client::spawn(&exe, &["--interpreter=vscode"], cwd, self.sink(id))
            .map_err(|e| format!("netcoredbg does not start: {e}"))?;
        self.use_client(id, client);
        Ok(())
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// The callback that hands a connection's messages to the UI thread.
    fn sink(&self, id: u64) -> impl Fn(Incoming) + Send + Clone + 'static {
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        move |m| {
            let _ = tx.send(Msg::Dap(id, m));
            if let Some(w) = &wake {
                w();
            }
        }
    }

    /// Makes `client` the connection requests go to and introduces Wyven to it.
    fn use_client(&mut self, id: u64, client: Client) {
        self.client = Some(client);
        self.client_id = id;
        self.configured = false;
        self.pending.clear();
        let adapter = self.script.map_or("coreclr", ScriptKind::adapter_id);
        self.request(
            "initialize",
            json!({
                "clientID": "wyven", "clientName": "Wyven", "adapterID": adapter,
                "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path",
                "supportsRunInTerminalRequest": true, "supportsStartDebuggingRequest": true,
                "supportsVariableType": true,
            }),
            Pending::Ignore,
        );
    }

    /// F5 on a Python or JavaScript file: starts its adapter (on another thread) and the file
    /// under it.
    pub fn start_script(&mut self, kind: ScriptKind, file: PathBuf, breakpoints: Breakpoints) {
        if self.active() {
            return;
        }
        self.script = Some(kind);
        self.run_only = false;
        self.breakpoints = breakpoints;
        self.phase = Phase::Building;
        self.exit_code = None;
        let id = self.new_id();
        let sink = self.sink(id);
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let dir = file.parent().unwrap_or(Path::new(".")).to_path_buf();
            let result = match kind {
                ScriptKind::Python => da::python_adapter(&dir).and_then(|(python, env)| {
                    let client = Client::spawn_with_env(&python, &["-m", "debugpy.adapter"], &dir, &env, sink)
                        .map_err(|e| format!("debugpy does not start: {e}"))?;
                    Ok(Prepared { id, client, server: None, launch: da::python_launch(&file, &python) })
                }),
                ScriptKind::Node => da::start_js_debug().and_then(|(mut child, addr)| match da::connect_when_ready(&addr, sink) {
                    Ok(client) => Ok(Prepared { id, client, server: Some((child, addr)), launch: da::node_launch(&file) }),
                    Err(e) => {
                        let _ = child.kill();
                        Err(e)
                    }
                }),
                ScriptKind::Rust | ScriptKind::Native => (|| {
                    let lldb = da::codelldb_exe().ok_or("The Rust/C/C++ debugger (CodeLLDB) is not installed: Alt → d → i installs it")?;
                    let (exe, cwd, language) = if kind == ScriptKind::Rust {
                        let (exe, root) = da::build_rust(&file)?;
                        (exe, root, "rust")
                    } else {
                        (da::build_native(&file)?, dir.clone(), if file.extension().is_some_and(|e| e == "c") { "c" } else { "cpp" })
                    };
                    let client = Client::spawn_with_env(&lldb, &[], &cwd, &[], sink).map_err(|e| format!("CodeLLDB does not start: {e}"))?;
                    Ok(Prepared { id, client, server: None, launch: da::lldb_launch(&exe, &cwd, language) })
                })(),
                ScriptKind::Go => da::start_dlv(&dir).and_then(|(mut child, addr)| match da::connect_when_ready(&addr, sink) {
                    // Kept to be stopped at the end; no address: Delve starts no child sessions.
                    Ok(client) => Ok(Prepared { id, client, server: Some((child, String::new())), launch: da::go_launch(&file) }),
                    Err(e) => {
                        let _ = child.kill();
                        Err(e)
                    }
                }),
            };
            let _ = tx.send(Msg::Prepared(result));
            if let Some(w) = wake {
                w();
            }
        });
    }

    /// Alt → d → i for JavaScript, Rust, C/C++ and Go: downloads js-debug or CodeLLDB, or
    /// installs Delve, in the background.
    pub fn install(&mut self, kind: ScriptKind) {
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let name = kind.adapter_name();
            let result = match kind {
                ScriptKind::Node => da::install_js_debug(),
                ScriptKind::Rust | ScriptKind::Native => da::install_codelldb(),
                ScriptKind::Go => da::install_delve(),
                ScriptKind::Python => Err("use pip install debugpy".into()),
            };
            let msg = match result {
                Ok(v) => format!("{name} {v} installed: F5 debugs {} files", kind.label()),
                Err(e) => format!("{name} could not be installed: {e}"),
            };
            let _ = tx.send(Msg::Installed(msg));
            if let Some(w) = wake {
                w();
            }
        });
    }

    fn request(&mut self, command: &str, args: Value, pending: Pending) {
        if let Some(c) = &self.client {
            let seq = c.request(command, args);
            self.pending.insert(seq, pending);
        }
    }

    /// Shift+F5.
    pub fn stop(&mut self) {
        if self.client.is_some() {
            self.request("disconnect", json!({ "terminateDebuggee": true }), Pending::Ignore);
        }
        if let Some((_, p)) = &self.parent {
            p.request("disconnect", json!({ "terminateDebuggee": true }));
        }
        self.end();
    }

    fn end(&mut self) {
        if let Some(mut c) = self.client.take() {
            // Give the adapter a moment to detach cleanly, then make sure it is gone.
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                c.kill();
            });
        }
        if let Some(mut child) = self.child.take()
            && child.try_wait().ok().flatten().is_none()
        {
            let _ = child.kill();
        }
        if let Some((_, mut parent)) = self.parent.take() {
            parent.kill();
        }
        if let Some((mut server, _)) = self.server.take() {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(500));
                let _ = server.kill();
            });
        }
        self.script = None;
        self.launch_args = None;
        self.client_id = 0;
        self.phase = Phase::Idle;
        self.pending.clear();
        self.frames.clear();
        self.vars.clear();
        self.attach_pid = None;
        for w in &mut self.watches {
            w.value.clear();
        }
    }

    pub fn continue_(&mut self) {
        if self.phase == Phase::Stopped {
            let t = self.thread;
            self.request("continue", json!({ "threadId": t }), Pending::Ignore);
        }
    }

    pub fn step(&mut self, command: &str) {
        if self.phase == Phase::Stopped {
            let t = self.thread;
            self.request(command, json!({ "threadId": t }), Pending::Ignore);
        }
    }

    /// Breakpoints of one file changed (F9, click, edits, conditions).
    pub fn set_breakpoints(&mut self, path: &Path, bps: &[Bp]) {
        if bps.is_empty() {
            self.breakpoints.remove(path);
        } else {
            self.breakpoints.insert(path.to_path_buf(), bps.to_vec());
        }
        if self.configured {
            self.send_breakpoints(path, bps);
        }
    }

    fn send_breakpoints(&mut self, path: &Path, bps: &[Bp]) {
        let bps: Vec<Value> = bps.iter().map(Bp::to_dap).collect();
        self.request(
            "setBreakpoints",
            json!({ "source": { "path": windows_path(path) }, "breakpoints": bps }),
            Pending::Ignore,
        );
    }

    pub fn add_watch(&mut self, expr: String) {
        self.watches.push(Watch { expr, value: String::new() });
        if self.phase == Phase::Stopped {
            let i = self.watches.len() - 1;
            self.evaluate_watch(i);
        }
    }

    fn evaluate_watch(&mut self, i: usize) {
        let Some(frame) = self.frames.get(self.frame).map(|f| f.id) else { return };
        let expr = self.watches[i].expr.clone();
        self.request("evaluate", json!({ "expression": expr, "frameId": frame, "context": "watch" }), Pending::Watch(i));
    }

    /// Value of an expression under the mouse while paused.
    pub fn hover(&mut self, expr: String, x: f32, y: f32) {
        let Some(frame) = self.frames.get(self.frame).map(|f| f.id) else { return };
        self.request(
            "evaluate",
            json!({ "expression": expr, "frameId": frame, "context": "hover" }),
            Pending::Hover { x, y, expr },
        );
    }

    fn select_frame(&mut self, i: usize) -> Option<DebugAction> {
        let f = self.frames.get(i)?.clone();
        self.frame = i;
        self.vars.clear();
        self.request("scopes", json!({ "frameId": f.id }), Pending::Scopes);
        for w in 0..self.watches.len() {
            self.evaluate_watch(w);
        }
        f.path.map(|p| DebugAction::ShowLocation(p, f.line))
    }

    /// Handles everything that arrived from the build thread and the adapter.
    pub fn poll(&mut self) -> Vec<DebugAction> {
        let mut out = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Built(Err(e)) => {
                    self.phase = Phase::Idle;
                    out.push(DebugAction::Message(e));
                }
                Msg::Built(Ok(launch)) => {
                    if self.phase != Phase::Building {
                        continue; // stopped while building
                    }
                    if self.run_only {
                        self.phase = Phase::Idle;
                        let name = launch.dll.file_stem().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                        match spawn_program(&launch, false) {
                            Ok(_) => out.push(DebugAction::Message(format!("{name} started without the debugger"))),
                            Err(e) => out.push(DebugAction::Message(e)),
                        }
                        continue;
                    }
                    match self.launch(&launch) {
                        Ok(()) => self.phase = Phase::Starting,
                        Err(e) => {
                            self.end();
                            out.push(DebugAction::Message(e));
                        }
                    }
                }
                Msg::Prepared(Err(e)) => {
                    self.end();
                    out.push(DebugAction::Message(e));
                    out.push(DebugAction::Ended);
                }
                Msg::Prepared(Ok(p)) => {
                    if self.phase != Phase::Building {
                        continue; // stopped meanwhile; dropping the client ends the adapter
                    }
                    self.server = p.server;
                    self.launch_args = Some(("launch".into(), p.launch));
                    self.use_client(p.id, p.client);
                    self.phase = Phase::Starting;
                }
                Msg::Installed(msg) => out.push(DebugAction::Message(msg)),
                Msg::Dap(id, incoming) if id == self.client_id => self.handle(incoming, &mut out),
                Msg::Dap(id, incoming) if self.parent.as_ref().is_some_and(|p| p.0 == id) => self.handle_parent(incoming, &mut out),
                Msg::Dap(..) => {} // an old connection
            }
        }
        out
    }

    fn launch(&mut self, l: &Launch) -> Result<(), String> {
        let child = spawn_program(l, true)?;
        self.attach_pid = Some(child.id());
        self.child = Some(child);
        self.spawn_adapter(&l.project_dir)
    }

    fn handle(&mut self, incoming: Incoming, out: &mut Vec<DebugAction>) {
        match incoming {
            Incoming::Response { request_seq, command, result } => {
                let pending = self.pending.remove(&request_seq).unwrap_or(Pending::Ignore);
                match (command.as_str(), result) {
                    ("initialize", Ok(_)) => match self.launch_args.take() {
                        Some((command, args)) => self.request(&command, args, Pending::Ignore),
                        None => {
                            let pid = self.attach_pid.unwrap_or(0);
                            self.request("attach", json!({ "processId": pid }), Pending::Ignore);
                        }
                    },
                    ("attach" | "launch", Err(e)) => {
                        out.push(DebugAction::Message(format!("{} failed: {e}", if command == "launch" { "Start" } else { "Attach" })));
                        self.end();
                        out.push(DebugAction::Ended);
                    }
                    (_, Ok(body)) => self.response(pending, body, out),
                    (_, Err(e)) => match pending {
                        Pending::Watch(i) => {
                            if let Some(w) = self.watches.get_mut(i) {
                                w.value = format!("⚠ {e}");
                            }
                        }
                        // Answers for a stop that is already over (the program went on) fail: no news.
                        Pending::Hover { .. } | Pending::Ignore | Pending::Scopes | Pending::Variables { .. } => {
                            log::debug!("dap {command} failed: {e}")
                        }
                        _ => out.push(DebugAction::Message(format!("Debugger: {command} failed: {e}"))),
                    },
                }
            }
            Incoming::Event { event, body } => match event.as_str() {
                "initialized" => {
                    let all: Vec<(PathBuf, Vec<Bp>)> =
                        self.breakpoints.iter().map(|(p, l)| (p.clone(), l.clone())).collect();
                    for (path, lines) in all {
                        self.send_breakpoints(&path, &lines);
                    }
                    let filters = self.script.map_or_else(|| json!(["user-unhandled"]), ScriptKind::exception_filters);
                    self.request("setExceptionBreakpoints", json!({ "filters": filters }), Pending::Ignore);
                    self.request("configurationDone", json!({}), Pending::Ignore);
                    self.configured = true;
                    self.phase = Phase::Running;
                }
                "stopped" => {
                    self.phase = Phase::Stopped;
                    self.thread = body["threadId"].as_i64().unwrap_or(self.thread);
                    self.stop_reason = body["reason"].as_str().unwrap_or("paused").to_string();
                    if let Some(text) = body["text"].as_str().or(body["description"].as_str())
                        && self.stop_reason == "exception"
                    {
                        out.push(DebugAction::Message(format!("Exception: {text}")));
                    }
                    let t = self.thread;
                    self.request("stackTrace", json!({ "threadId": t, "startFrame": 0, "levels": 50 }), Pending::StackTrace);
                }
                "continued" => {
                    self.phase = Phase::Running;
                    self.frames.clear();
                    self.vars.clear();
                    out.push(DebugAction::ClearLocation);
                }
                "exited" => self.exit_code = body["exitCode"].as_i64(),
                "terminated" => {
                    let code = self.exit_code.map_or(String::new(), |c| format!(" with code {c}"));
                    self.end();
                    out.push(DebugAction::ClearLocation);
                    out.push(DebugAction::Message(format!("Program ended{code}")));
                    out.push(DebugAction::Ended);
                }
                "output" => {
                    // Logpoints, the adapter's notes and (Delve) the program's own output.
                    if body["category"] != "telemetry"
                        && let Some(text) = body["output"].as_str()
                        && !text.trim().is_empty()
                    {
                        out.push(DebugAction::Output(text.trim_end().to_string()));
                    }
                }
                _ => {}
            },
            Incoming::Request { seq, command, arguments } => self.reverse_request(seq, &command, &arguments, false, out),
            Incoming::Exited => {
                if self.active() {
                    self.end();
                    out.push(DebugAction::ClearLocation);
                    out.push(DebugAction::Message("Debugger stopped".into()));
                    out.push(DebugAction::Ended);
                }
            }
        }
    }

    /// js-debug's first connection after the program got its own session: it only starts
    /// programs and reports the end.
    fn handle_parent(&mut self, incoming: Incoming, out: &mut Vec<DebugAction>) {
        match incoming {
            Incoming::Request { seq, command, arguments } => self.reverse_request(seq, &command, &arguments, true, out),
            Incoming::Event { event, .. } if event == "terminated" => {
                self.end();
                out.push(DebugAction::ClearLocation);
                out.push(DebugAction::Message("Program ended".into()));
                out.push(DebugAction::Ended);
            }
            Incoming::Exited if self.active() => {
                self.end();
                out.push(DebugAction::ClearLocation);
                out.push(DebugAction::Ended);
            }
            _ => {}
        }
    }

    /// Requests from the adapter: `runInTerminal` starts the program in a console window,
    /// `startDebugging` (js-debug) opens the program's own session as a second connection.
    fn reverse_request(&mut self, seq: i64, command: &str, args: &Value, from_parent: bool, out: &mut Vec<DebugAction>) {
        let reply = |this: &Self, ok: bool, body: Value| {
            let client = if from_parent { this.parent.as_ref().map(|p| &p.1) } else { this.client.as_ref() };
            if let Some(c) = client {
                c.respond(seq, command, ok, body);
            }
        };
        match command {
            "runInTerminal" => match da::run_in_terminal(args, self.script.is_some_and(ScriptKind::pause_at_exit)) {
                Ok(child) => {
                    reply(self, true, json!({ "processId": child.id() }));
                    self.child = Some(child);
                }
                Err(e) => {
                    reply(self, false, json!({ "error": { "id": 1, "format": e.clone() } }));
                    out.push(DebugAction::Message(e));
                }
            },
            "startDebugging" if !from_parent && self.parent.is_none() => {
                let Some(addr) = self.server.as_ref().map(|s| s.1.clone()) else {
                    reply(self, false, json!({}));
                    return;
                };
                reply(self, true, json!({}));
                let id = self.new_id();
                match Client::connect(&addr, self.sink(id)) {
                    Ok(child) => {
                        let request = args["request"].as_str().unwrap_or("launch").to_string();
                        self.launch_args = Some((request, args["configuration"].clone()));
                        let old_id = self.client_id;
                        if let Some(old) = self.client.take() {
                            self.parent = Some((old_id, old));
                        }
                        self.use_client(id, child);
                    }
                    Err(e) => out.push(DebugAction::Message(format!("js-debug: {e}"))),
                }
            }
            _ => reply(self, false, json!({})),
        }
    }

    fn response(&mut self, pending: Pending, body: Value, out: &mut Vec<DebugAction>) {
        match pending {
            Pending::StackTrace => {
                self.frames = body["stackFrames"]
                    .as_array()
                    .map(|a| a.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .map(|f| Frame {
                        id: f["id"].as_i64().unwrap_or(0),
                        name: f["name"].as_str().unwrap_or("?").to_string(),
                        path: f["source"]["path"].as_str().map(PathBuf::from),
                        line: (f["line"].as_u64().unwrap_or(1) as usize).saturating_sub(1),
                    })
                    .collect();
                // Show the first frame with source code (skips framework frames).
                let first = self.frames.iter().position(|f| f.path.is_some()).unwrap_or(0);
                if let Some(a) = self.select_frame(first) {
                    out.push(a);
                }
            }
            Pending::Scopes => {
                if let Some(r) = body["scopes"][0]["variablesReference"].as_i64() {
                    self.request("variables", json!({ "variablesReference": r }), Pending::Variables { after: None, depth: 0 });
                }
            }
            Pending::Variables { after, depth } => {
                let vars: Vec<Var> = body["variables"]
                    .as_array()
                    .map(|a| a.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .map(|v| Var {
                        name: v["name"].as_str().unwrap_or("?").to_string(),
                        value: v["value"].as_str().unwrap_or("").to_string(),
                        reference: v["variablesReference"].as_i64().unwrap_or(0),
                        depth,
                        expanded: false,
                    })
                    .collect();
                match after {
                    None => self.vars = vars,
                    Some(i) if i < self.vars.len() => {
                        self.vars[i].expanded = true;
                        let tail = self.vars.split_off(i + 1);
                        self.vars.extend(vars);
                        self.vars.extend(tail);
                    }
                    Some(_) => {}
                }
            }
            Pending::Watch(i) => {
                if let Some(w) = self.watches.get_mut(i) {
                    w.value = body["result"].as_str().unwrap_or("").to_string();
                }
            }
            Pending::Hover { x, y, expr } => {
                let value = body["result"].as_str().unwrap_or("");
                let ty = body["type"].as_str().map_or(String::new(), |t| format!("  ({t})"));
                out.push(DebugAction::Hover { text: format!("{expr} = {value}{ty}"), x, y });
            }
            Pending::Ignore => {}
        }
    }

    fn toggle_var(&mut self, i: usize) {
        let Some(v) = self.vars.get(i).cloned() else { return };
        if v.reference <= 0 {
            return;
        }
        if v.expanded {
            let end = self.vars[i + 1..].iter().position(|c| c.depth <= v.depth).map_or(self.vars.len(), |p| i + 1 + p);
            self.vars.drain(i + 1..end);
            self.vars[i].expanded = false;
        } else {
            self.request(
                "variables",
                json!({ "variablesReference": v.reference }),
                Pending::Variables { after: Some(i), depth: v.depth + 1 },
            );
        }
    }

    // ----- panel -----

    pub fn set_font(&mut self, font: FontMetrics) {
        self.font = font;
        self.buffer.set_metrics(Metrics::new(font.size, font.line_h));
    }

    pub fn set_area(&mut self, area: Rect) {
        self.area = area;
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        let a = self.area;
        x >= a.x && x < a.x + a.w && y >= a.y && y < a.y + a.h
    }

    fn build_rows(&mut self, breakpoints: &Breakpoints) {
        let mut rows = vec![Row::Header("VARIABLES".into())];
        if self.vars.is_empty() {
            rows.push(Row::Info(if self.phase == Phase::Stopped { "(none)" } else { "(only while paused)" }.into()));
        }
        rows.extend((0..self.vars.len()).map(Row::Var));
        rows.push(Row::Header("WATCH".into()));
        if self.watches.is_empty() {
            rows.push(Row::Info("Alt → d → w adds an expression".into()));
        }
        rows.extend((0..self.watches.len()).map(Row::Watch));
        rows.push(Row::Header("CALL STACK".into()));
        if self.frames.is_empty() {
            rows.push(Row::Info("(only while paused)".into()));
        }
        rows.extend((0..self.frames.len()).map(Row::Frame));
        rows.push(Row::Header("BREAKPOINTS".into()));
        if breakpoints.values().all(Vec::is_empty) {
            rows.push(Row::Info("F9 or a click on a line number sets one".into()));
        }
        for (path, bps) in breakpoints {
            for b in bps {
                rows.push(Row::Breakpoint(path.clone(), b.clone()));
            }
        }
        self.rows = rows;
        let selectable = |r: &Row| !matches!(r, Row::Header(_) | Row::Info(_));
        if !self.rows.get(self.selected).is_some_and(selectable) {
            self.selected = self.rows.iter().position(selectable).unwrap_or(0);
        }
    }

    fn visible_rows(&self) -> usize {
        (((self.area.y + self.area.h - self.list_y) / self.font.line_h).floor() as usize).max(1)
    }

    fn move_selection(&mut self, delta: isize) {
        let selectable: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !matches!(r, Row::Header(_) | Row::Info(_)))
            .map(|(i, _)| i)
            .collect();
        if selectable.is_empty() {
            return;
        }
        let cur = selectable.iter().position(|&i| i == self.selected).unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, selectable.len() as isize - 1) as usize;
        self.selected = selectable[next];
        let vis = self.visible_rows();
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + vis {
            self.scroll = self.selected + 1 - vis;
        }
    }

    pub fn scroll_by(&mut self, lines: isize) {
        let max = self.rows.len().saturating_sub(self.visible_rows()) as isize;
        self.scroll = (self.scroll as isize + lines).clamp(0, max.max(0)) as usize;
    }

    fn activate(&mut self, row: usize) -> PanelAction {
        match self.rows.get(row).cloned() {
            Some(Row::Var(i)) => {
                self.toggle_var(i);
                PanelAction::None
            }
            Some(Row::Frame(i)) => match self.select_frame(i) {
                Some(DebugAction::ShowLocation(p, l)) => PanelAction::Jump(p, l),
                _ => PanelAction::None,
            },
            Some(Row::Breakpoint(p, b)) => PanelAction::Jump(p, b.line),
            _ => PanelAction::None,
        }
    }

    pub fn key(&mut self, event: &KeyEvent) -> PanelAction {
        match event.key_without_modifiers() {
            Key::Named(NamedKey::Escape) => PanelAction::Close,
            Key::Named(NamedKey::ArrowDown) => {
                self.move_selection(1);
                PanelAction::None
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.move_selection(-1);
                PanelAction::None
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => self.activate(self.selected),
            Key::Named(NamedKey::ArrowRight) => match self.rows.get(self.selected) {
                Some(&Row::Var(i)) if !self.vars[i].expanded => self.activate(self.selected),
                _ => PanelAction::None,
            },
            Key::Named(NamedKey::ArrowLeft) => match self.rows.get(self.selected) {
                Some(&Row::Var(i)) if self.vars[i].expanded => self.activate(self.selected),
                _ => PanelAction::None,
            },
            Key::Named(NamedKey::Delete | NamedKey::Backspace) => match self.rows.get(self.selected).cloned() {
                Some(Row::Watch(i)) => {
                    self.watches.remove(i);
                    PanelAction::None
                }
                Some(Row::Breakpoint(p, b)) => PanelAction::RemoveBreakpoint(p, b.line),
                _ => PanelAction::None,
            },
            _ => PanelAction::None,
        }
    }

    /// The row whose (possibly wrapped) text is at `y`.
    fn row_at(&self, y: f32) -> Option<usize> {
        let top = self.area.y + self.font.line_h * 0.2;
        let lh = self.font.line_h;
        let (line, _) = self.runs.iter().find(|(_, t)| y >= top + t && y < top + t + lh)?;
        line.checked_sub(HEADER_LINES).map(|l| self.scroll + l)
    }

    pub fn click(&mut self, y: f32) -> PanelAction {
        let Some(row) = self.row_at(y) else { return PanelAction::None };
        if matches!(self.rows.get(row), None | Some(Row::Header(_)) | Some(Row::Info(_))) {
            return PanelAction::None;
        }
        self.selected = row;
        self.activate(row)
    }

    pub fn prepare(&mut self, fs: &mut FontSystem, theme: &Theme, focused: bool, breakpoints: &Breakpoints) {
        self.build_rows(breakpoints);
        let attrs = Attrs::new().family(Family::Name(&self.family));
        let status_color = match self.phase {
            Phase::Stopped => theme.accent,
            Phase::Idle => theme.panel_dim,
            _ => theme.git_added,
        };
        let mut spans: Vec<(String, Rgba)> = vec![
            ("DEBUG  ·  ".into(), theme.panel_dim),
            (format!("{}\n", self.status_text()), status_color),
            ("F5 start/continue · F10 over · F11 into\nShift+F11 out · Shift+F5 stop · F9 breakpoint\n".into(), theme.panel_dim),
        ];
        let header_lines = HEADER_LINES;
        let vis = self.visible_rows();
        for (i, row) in self.rows.iter().enumerate().skip(self.scroll).take(vis) {
            let (text, color) = match row {
                Row::Header(h) => (h.clone(), theme.panel_dim),
                Row::Info(t) => (format!("  {t}"), theme.panel_dim),
                Row::Var(v) => {
                    let v = &self.vars[*v];
                    let arrow = if v.reference > 0 { if v.expanded { "▾ " } else { "▸ " } } else { "  " };
                    (format!("{}{arrow}{} = {}", "  ".repeat(v.depth + 1), v.name, v.value), theme.panel_text)
                }
                Row::Watch(w) => {
                    let w = &self.watches[*w];
                    let value = if w.value.is_empty() { "…" } else { &w.value };
                    (format!("  {} = {value}", w.expr), theme.panel_text)
                }
                Row::Frame(f) => {
                    let fr = &self.frames[*f];
                    let marker = if *f == self.frame { "➜ " } else { "  " };
                    let place = fr.path.as_ref().map_or(String::new(), |p| {
                        format!("  {}:{}", p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned()), fr.line + 1)
                    });
                    (format!("{marker}{}{place}", fr.name), if fr.path.is_some() { theme.panel_text } else { theme.panel_dim })
                }
                Row::Breakpoint(p, b) => {
                    let name = p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                    let extra = match (&b.condition, &b.log) {
                        (_, Some(m)) => format!("   log “{m}”"),
                        (Some(c), None) => format!("   if {c}"),
                        _ => String::new(),
                    };
                    (format!("  {} {name}:{}{extra}", b.mark(), b.line + 1), theme.panel_text)
                }
            };
            let color = if i == self.selected && focused { theme.tab_text_active } else { color };
            spans.push((format!("{text}\n"), color));
        }
        let width = (self.area.w - 2.0 * self.font.cell_w).max(self.font.cell_w * 4.0);
        let key = crate::chrome::spans_key(spans.iter().map(|(t, c)| (t.as_str(), *c)), crate::chrome::size_key(width, self.font.size));
        if key != self.shaped_key {
            self.shaped_key = key;
            self.buffer.set_size(Some(width), None);
            self.buffer.set_rich_text(
                spans.iter().map(|(t, c)| (t.as_str(), attrs.clone().color(c.to_glyphon()))),
                &attrs,
                Shaping::Advanced,
                None,
            );
            self.buffer.shape_until_scroll(fs, false);
            self.runs = self.buffer.layout_runs().map(|r| (r.line_i, r.line_top)).collect();
        }
        let top_y = self.area.y + self.font.line_h * 0.2;
        let first = self.runs.iter().find(|(l, _)| *l >= header_lines).map_or(header_lines as f32 * self.font.line_h, |r| r.1);
        self.list_y = top_y + first;
    }

    pub fn draw<'a>(&'a self, theme: &Theme, focused: bool, under: &mut Vec<Quad>, text: &mut Vec<TextBlock<'a>>) {
        let a = self.area;
        let lh = self.font.line_h;
        under.push(Quad { x: a.x, y: a.y, w: a.w, h: a.h, color: theme.panel_bg });
        if self.selected >= self.scroll {
            // Every shaped line of the selected row (it may wrap).
            let line = self.selected - self.scroll + HEADER_LINES;
            let color = if focused { theme.row_selected } else { theme.row_selected_unfocused };
            for &(_, t) in self.runs.iter().filter(|(l, _)| *l == line) {
                under.push(Quad { x: a.x, y: a.y + lh * 0.2 + t, w: a.w, h: lh, color });
            }
        }
        let clip = Some([a.x as i32, a.y as i32, (a.x + a.w) as i32, (a.y + a.h) as i32]);
        text.push(TextBlock {
            buffer: &self.buffer,
            x: a.x + self.font.cell_w,
            y: a.y + lh * 0.2,
            color: theme.panel_text,
            clip,
        });
    }
}

/// Starts the built program with `dotnet` in its own console window.
fn spawn_program(l: &Launch, wait_for_debugger: bool) -> Result<Child, String> {
    let mut cmd = Command::new("dotnet");
    cmd.arg(&l.dll).current_dir(&l.project_dir).env("DOTNET_STARTUP_HOOKS", &l.hook);
    if wait_for_debugger {
        cmd.env("WYVEN_DEBUG_WAIT", "1");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        cmd.creation_flags(CREATE_NEW_CONSOLE);
    }
    cmd.spawn().map_err(|e| format!("Program does not start: {e}"))
}

/// netcoredbg matches source paths exactly as stored in the PDB: Windows paths with `\`.
fn windows_path(path: &Path) -> String {
    let s = path.display().to_string();
    if cfg!(windows) { s.replace('/', "\\") } else { s }
}

fn dotnet(args: &[&str], cwd: &Path) -> Result<std::process::Output, String> {
    let mut cmd = Command::new("dotnet");
    cmd.args(args).current_dir(cwd).env("DOTNET_CLI_UI_LANGUAGE", "en").env("DOTNET_NOLOGO", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output().map_err(|e| format!("dotnet cannot be started: {e}"))
}

/// Builds the startup hook once into the config folder.
fn ensure_hook() -> Result<PathBuf, String> {
    let dir = crate::config::config_dir().ok_or("no config folder")?.join("debughook");
    let dll = dir.join("bin").join("Debug").join("netstandard2.1").join("WyvenDebugHook.dll");
    let source = dir.join("StartupHook.cs");
    let current = std::fs::read_to_string(&source).ok();
    if dll.is_file() && current.as_deref() == Some(HOOK_SOURCE) {
        return Ok(dll);
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("WyvenDebugHook.csproj"), HOOK_PROJECT).map_err(|e| e.to_string())?;
    std::fs::write(&source, HOOK_SOURCE).map_err(|e| e.to_string())?;
    let out = dotnet(&["build", "-c", "Debug", "-v", "q"], &dir)?;
    if !out.status.success() || !dll.is_file() {
        return Err(format!("Debug helper does not build: {}", first_error(&out)));
    }
    Ok(dll)
}

/// The first `error` line of a build, or the last output line.
fn first_error(out: &std::process::Output) -> String {
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    text.lines()
        .find(|l| l.contains(": error "))
        .or_else(|| text.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("unknown error")
        .trim()
        .to_string()
}

fn build(project: &Path) -> Result<Launch, String> {
    let project_dir = project.parent().ok_or("project has no folder")?.to_path_buf();
    let hook = ensure_hook()?;
    let p = project.display().to_string();
    let out = dotnet(&["build", &p, "-v", "q", "-clp:NoSummary"], &project_dir)?;
    if !out.status.success() {
        return Err(format!("Build failed: {}", first_error(&out)));
    }
    let out = dotnet(&["msbuild", &p, "-getProperty:TargetPath"], &project_dir)?;
    let dll = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if !dll.is_file() {
        return Err(format!("Built program not found ({})", dll.display()));
    }
    Ok(Launch { dll, project_dir, hook })
}

/// Projects that can be started (`OutputType` Exe/WinExe or a web SDK), the one containing
/// `near` first.
pub fn runnable_projects(root: &Path, near: Option<&Path>) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(read) = std::fs::read_dir(dir) else { return };
        for e in read.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                let ignored = crate::explorer::IGNORED.iter().any(|i| i.eq_ignore_ascii_case(&name));
                if depth > 0 && !ignored && !name.starts_with('.') {
                    walk(&p, depth - 1, out);
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("csproj")) {
                out.push(p);
            }
        }
    }
    let mut all = Vec::new();
    walk(root, 4, &mut all);
    let mut out: Vec<PathBuf> = all
        .into_iter()
        .filter(|p| {
            let text = std::fs::read_to_string(p).unwrap_or_default();
            text.contains("<OutputType>Exe") || text.contains("<OutputType>WinExe") || text.contains("Microsoft.NET.Sdk.Web")
        })
        .collect();
    out.sort();
    if let Some(near) = near {
        // The deepest project folder that contains the file wins.
        out.sort_by_key(|p| {
            let dir = p.parent().unwrap_or(p);
            if near.starts_with(dir) { std::cmp::Reverse(dir.components().count()) } else { std::cmp::Reverse(0) }
        });
    }
    out
}

/// Running processes that may be .NET programs: (name, pid).
pub fn dotnet_processes() -> Vec<(String, u32)> {
    let mut cmd = Command::new("tasklist");
    cmd.args(["/fo", "csv", "/nh"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let Ok(out) = cmd.output() else { return Vec::new() };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut list: Vec<(String, u32)> = text
        .lines()
        .filter_map(|l| {
            let mut fields = l.split("\",\"").map(|f| f.trim_matches('"'));
            let name = fields.next()?.to_string();
            let pid = fields.next()?.parse().ok()?;
            Some((name, pid))
        })
        .filter(|(n, _)| {
            let n = n.to_lowercase();
            n.starts_with("dotnet") || n.starts_with("godot")
        })
        .collect();
    list.sort();
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runnable_projects_prefer_the_one_with_the_file() {
        let dir = std::env::temp_dir().join(format!("wyven-debug-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (sub, kind) in [("App", "Exe"), ("Tool", "Exe"), ("Lib", "Library")] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
            std::fs::write(
                dir.join(sub).join(format!("{sub}.csproj")),
                format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>{kind}</OutputType></PropertyGroup></Project>"),
            )
            .unwrap();
        }
        let found = runnable_projects(&dir, Some(&dir.join("Tool").join("Program.cs")));
        let names: Vec<String> = found.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["Tool.csproj", "App.csproj"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A whole session against the real tools: `cargo test -p wyven-app -- --ignored debug_session`.
    #[test]
    #[ignore = "needs dotnet and netcoredbg; opens a console window"]
    fn debug_session_stops_steps_and_stops() {
        let dir = std::env::temp_dir().join(format!("wyven-debug-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let project = dir.join("App.csproj");
        std::fs::write(
            &project,
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework></PropertyGroup></Project>",
        )
        .unwrap();
        let source = dir.join("Program.cs");
        std::fs::write(
            &source,
            "class P
{
    static void Main()
    {
        int a = 2;
        int b = a * 21;
        System.Console.WriteLine(b);
    }
}
",
        )
        .unwrap();
        let mut fs = FontSystem::new();
        let font = FontMetrics { size: 14.0, line_h: 20.0, cell_w: 8.0 };
        let mut d = Debugger::new(&mut fs, font, "monospace".into());
        d.set_wake(|| {});
        let mut bps = Breakpoints::new();
        bps.insert(source.clone(), vec![Bp::at(5)]); // int b = a * 21;
        d.start(project, bps);
        let wait_for = |d: &mut Debugger, want: &dyn Fn(&DebugAction) -> bool| -> bool {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
            while std::time::Instant::now() < until {
                for a in d.poll() {
                    if let DebugAction::Message(m) = &a {
                        eprintln!("message: {m}");
                    }
                    if want(&a) {
                        return true;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        };
        assert!(wait_for(&mut d, &|a| matches!(a, DebugAction::ShowLocation(_, 5))), "no stop at line 6");
        // Locals arrive right after the stop.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while d.vars.is_empty() && std::time::Instant::now() < until {
            d.poll();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let a = d.vars.iter().find(|v| v.name == "a").map(|v| v.value.clone());
        assert_eq!(a.as_deref(), Some("2"));
        d.step("next");
        assert!(wait_for(&mut d, &|a| matches!(a, DebugAction::ShowLocation(_, 6))), "step did not reach line 7");
        d.stop();
        assert_eq!(d.phase, Phase::Idle);
        std::thread::sleep(std::time::Duration::from_millis(500));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Python (debugpy) and Node (js-debug) against the real adapters: stop at a breakpoint,
    /// read a local, step, stop. `cargo test -p wyven-app -- --ignored script_sessions --nocapture`
    #[test]
    #[ignore = "needs debugpy and js-debug; opens console windows"]
    fn script_sessions_stop_step_and_stop() {
        let dir = std::env::temp_dir().join(format!("wyven-script-debug-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cases = [
            (ScriptKind::Python, "main.py", "a = 2\nb = a * 21\nprint(b)\n"),
            (ScriptKind::Node, "main.js", "let a = 2;\nlet b = a * 21;\nconsole.log(b);\n"),
        ];
        for (kind, name, text) in cases {
            let source = dir.join(name);
            std::fs::write(&source, text).unwrap();
            let mut fs = FontSystem::new();
            let font = FontMetrics { size: 14.0, line_h: 20.0, cell_w: 8.0 };
            let mut d = Debugger::new(&mut fs, font, "monospace".into());
            d.set_wake(|| {});
            let mut bps = Breakpoints::new();
            bps.insert(source.clone(), vec![Bp::at(1)]); // b = a * 21
            d.start_script(kind, source.clone(), bps);
            let wait_for = |d: &mut Debugger, want: &dyn Fn(&DebugAction) -> bool| -> bool {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
                while std::time::Instant::now() < until {
                    for a in d.poll() {
                        if let DebugAction::Message(m) = &a {
                            eprintln!("{}: {m}", kind.label());
                        }
                        if want(&a) {
                            return true;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                false
            };
            let started = std::time::Instant::now();
            assert!(wait_for(&mut d, &|a| matches!(a, DebugAction::ShowLocation(_, 1))), "{}: no stop at line 2", kind.label());
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !d.vars.iter().any(|v| v.name == "a") && std::time::Instant::now() < until {
                d.poll();
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let a = d.vars.iter().find(|v| v.name == "a").map(|v| v.value.clone());
            println!("{}: stopped after {:.1} s, a = {a:?}", kind.label(), started.elapsed().as_secs_f32());
            assert_eq!(a.as_deref(), Some("2"));
            d.step("next");
            assert!(wait_for(&mut d, &|a| matches!(a, DebugAction::ShowLocation(_, 2))), "{}: step did not reach line 3", kind.label());
            d.stop();
            assert_eq!(d.phase, Phase::Idle);
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Python (debugpy) and Rust (CodeLLDB): a plain breakpoint, a step, a conditional
    /// breakpoint in a loop and a logpoint. `cargo test -p wyven-app -- --ignored conditions --nocapture`
    #[test]
    #[ignore = "needs debugpy and CodeLLDB; opens console windows"]
    fn sessions_with_conditions_and_logpoints() {
        let dir = std::env::temp_dir().join(format!("wyven-bp-debug-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("rs").join("src")).unwrap();
        std::fs::write(dir.join("rs").join("Cargo.toml"), "[package]
name = \"bp\"
version = \"0.1.0\"
edition = \"2021\"
").unwrap();
        let py = "a = 2
b = a * 21
total = 0
for i in range(10):
    total += i
print(b, total)
";
        let rs = "fn main() {
    let a = 2;
    let b = a * 21;
    let mut total = 0;
    for i in 0..10 {
        total += i;
    }
    println!(\"{b} {total}\");
}
";
        // (kind, file, text, plain breakpoint line, line after a step, loop line, print line)
        let cases = [
            (ScriptKind::Python, dir.join("main.py"), py, 1, 2, 4, 5),
            (ScriptKind::Rust, dir.join("rs").join("src").join("main.rs"), rs, 2, 3, 5, 7),
        ];
        for (kind, source, text, plain, next, looped, print) in cases {
            std::fs::write(&source, text).unwrap();
            let mut fs = FontSystem::new();
            let font = FontMetrics { size: 14.0, line_h: 20.0, cell_w: 8.0 };
            let mut d = Debugger::new(&mut fs, font, "monospace".into());
            d.set_wake(|| {});
            let mut bps = Breakpoints::new();
            bps.insert(
                source.clone(),
                vec![
                    Bp::at(plain),
                    Bp { line: looped, condition: Some("i == 5".into()), log: None },
                    Bp { line: print, condition: None, log: Some("total is {total}".into()) },
                ],
            );
            d.start_script(kind, source.clone(), bps);
            let wait_for = |d: &mut Debugger, want: &dyn Fn(&DebugAction) -> bool| -> bool {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
                while std::time::Instant::now() < until {
                    for a in d.poll() {
                        match &a {
                            DebugAction::Message(m) => eprintln!("{}: {m}", kind.label()),
                            DebugAction::Output(o) => eprintln!("{} output: {o}", kind.label()),
                            _ => {}
                        }
                        if want(&a) {
                            return true;
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                false
            };
            let var = |d: &mut Debugger, name: &str| {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !d.vars.iter().any(|v| v.name == name) && std::time::Instant::now() < until {
                    d.poll();
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                d.vars.iter().find(|v| v.name == name).map(|v| v.value.clone())
            };
            let started = std::time::Instant::now();
            assert!(wait_for(&mut d, &|a| matches!(a, DebugAction::ShowLocation(_, l) if *l == plain)), "{}: no stop at the breakpoint", kind.label());
            println!("{}: stopped after {:.1} s", kind.label(), started.elapsed().as_secs_f32());
            assert_eq!(var(&mut d, "a").as_deref(), Some("2"), "{}", kind.label());
            d.step("next");
            assert!(wait_for(&mut d, &|a| matches!(a, DebugAction::ShowLocation(_, l) if *l == next)), "{}: step", kind.label());
            d.continue_();
            assert!(wait_for(&mut d, &|a| matches!(a, DebugAction::ShowLocation(_, l) if *l == looped)), "{}: no stop in the loop", kind.label());
            d.vars.clear();
            assert_eq!(var(&mut d, "i").as_deref(), Some("5"), "{}: the condition i == 5", kind.label());
            d.continue_();
            // The logpoint writes (and does not stop).
            let logged = wait_for(&mut d, &|a| matches!(a, DebugAction::Output(o) if o.contains("total is 45")));
            assert!(logged, "{}: no logpoint output", kind.label());
            assert!(!matches!(d.phase, Phase::Stopped), "{}: the logpoint stopped", kind.label());
            d.stop();
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paths_use_backslashes_on_windows() {
        if cfg!(windows) {
            assert_eq!(windows_path(Path::new("C:/a/b.cs")), "C:\\a\\b.cs");
        }
    }
}
