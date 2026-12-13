//! User settings from `settings.toml` in Wyven's config folder.
//!
//! The file is created with commented defaults on first start. Unknown keys are reported (they
//! are usually typos), and a broken file never stops Wyven: the last good settings stay active.

use std::path::PathBuf;
use std::time::SystemTime;

use serde::Deserialize;

use crate::config::config_dir;

/// Written on first start. Every option is listed with its default value.
pub const TEMPLATE: &str = r#"# Wyven settings
# Saving (Ctrl+S) in Wyven applies them right away. Alt → , opens this file.

# Color theme: "dark" or "light" (also in the search field: Ctrl+Q, then >Theme)
theme = "dark"

[font]
# Font for code and interface. Empty = automatic
# (Cascadia Mono, Cascadia Code, JetBrains Mono, Consolas, …)
family = ""
# Font size in points (Ctrl++ / Ctrl+- only change it until restart)
size = 14
# Line height as a multiple of the font size
line_height = 1.5

[editor]
# Width of a tab in columns
tab_width = 4
# Indentation for files that have none yet: "spaces" or "tabs"
indent = "spaces"
# Show suggestions automatically while typing (Ctrl+Space always works)
auto_complete = true
# Enter after a { at the end of a line moves the brace to a line of its own (like Visual Studio):
# "csharp" (C# only), "all" (every language) or "off"
brace_new_line = "csharp"
# Type ( [ { " ' and the closing partner appears too
auto_close = true
# Inlay hints (parameter names like "value:") appear this many milliseconds after you stop typing
hints_delay_ms = 4000
# Comments with a marker in colors: // ! (red), // ? (blue), // TODO (orange), // * (green), // NOTE
colored_comments = true
# C#: warn about code that compiles but would fail when it runs (casts, Parse, / 0, indexes, null)
runtime_checks = true
# C#: a missing using (JsonSerializer, List, StringBuilder …) is added at the top by itself
# when only one namespace fits (several: Ctrl+. lets you choose)
auto_usings = true
# Brackets in colors by nesting depth
bracket_colors = true
# Thin lines at each indentation level
indent_guides = true
# Small squares showing colors written in CSS, HTML and XAML (click one to pick another color)
color_preview = true
# Save changed files by themselves shortly after you stop typing
auto_save = true
# How long to wait after the last change, in milliseconds
auto_save_delay_ms = 1000
# Show info when the mouse rests on a name for a moment
hover = true
# Minimap on the right: "blocks" (shape of the code), "bar" (narrow marker bar) or "off".
# Alt → v → m switches and saves it here.
minimap = "blocks"
# Keep the headers of the current namespace, class and method at the top while scrolling
# (Alt → v → s switches and saves it here)
sticky_scroll = true
# Long lines continue in the next row instead of running off the screen (Alt → v → w)
word_wrap = false
# Gray hints in C# code: parameter names at calls and the types behind `var` (Alt → v → i)
inlay_hints = true
# "3 references" above classes and methods; a click lists them (Alt → v → l)
code_lens = true
# Ctrl+S formats the file first: Prettier (when the project has it), Ruff or Black for Python,
# else the language server (Alt → c → f formats any time)
format_on_save = false
# Ruff (Python) and ESLint (JavaScript/TypeScript, when the project has it) check files when they
# are opened and saved; their findings show like the language server's
lint = true

[ui]
# Size of the interface font (explorer, tabs, status bar) relative to the code font
font_scale = 0.93
# Width of the explorer in characters
explorer_width = 30
# Show RAM and key-to-frame time in the status bar
show_metrics = false
# Compact mode: explorer and activity bar hidden, they float in at the left edge (Alt → v → k)
compact = false
# Font of the interface (tabs, explorer, menus, status bar); "" = the code font
font_family = "Segoe UI"
# Short movements: popups, the compact side bar, smooth wheel scrolling (about 100 ms)
animations = true

[ai]
# AI suggestions while typing (Tab accepts, Ctrl+→ one word, Esc dismisses).
# Alt → a → t switches them on/off, Alt → a → m switches the model.
enabled = true
# "local": a free code model on this PC via Ollama (nothing leaves the PC).
# "claude": Anthropic's API; needs your own paid API key (Alt → a → k), only the open file is sent.
provider = "local"
# Ollama model for "local" (install: ollama pull qwen2.5-coder:7b-base). Use a *base* model:
# chat ("instruct") models answer with explanations instead of just code.
local_model = "qwen2.5-coder:7b-base"
# Claude model for "claude": "haiku" (fast and cheap) or "sonnet" (better, a bit slower)
model = "haiku"
# Pause after typing, in milliseconds, before a suggestion is requested (it is prepared quietly)
delay_ms = 400
# Pause after typing, in milliseconds, before the prepared suggestion is shown
show_after_ms = 4000

[terminal]
# Shell for the terminal (Alt → t). Empty = automatic (PowerShell 7, else Windows PowerShell).
# Examples: "cmd.exe", "pwsh.exe", 'C:\Program Files\Git\bin\bash.exe'
# (write paths with \ in single quotes)
shell = ""
# Shell start arguments, e.g. ["-NoLogo"]
args = []
# Height of the terminal in percent of the window
height = 35

[update]
# Where Wyven looks for new versions: the address of update.json (https://… or a folder path
# like '\\server\wyven\update.json'). Empty = the official releases on GitHub; "off" = none.
url = ""
# Check automatically (at most once a day). "Help: Check for Updates" always works.
check = true

# Language servers. Wyven finds these by itself: Roslyn (C#), TypeScript, HTML/CSS/JSON,
# Pyright or pylsp (Python), rust-analyzer, clangd (C/C++), gopls (Go), Eclipse JDT LS (Java),
# Intelephense (PHP), bash-language-server, yaml-language-server. A missing one: open a file of
# that language and press Alt → c → i to install it; Alt → c → s restarts the server.
# Your own server for a language (name or VS Code id, e.g. python, cpp, toml, markdown):
# [lsp.toml]
# command = "taplo"
# args = ["lsp", "stdio"]
# Switch a language's server off:
# [lsp.php]
# enabled = false
"#;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub theme: String,
    pub font: FontSettings,
    pub editor: EditorSettings,
    pub ui: UiSettings,
    pub terminal: TerminalSettings,
    pub ai: AiSettings,
    pub update: UpdateSettings,
    /// Language servers per language: `[lsp.go] command = "gopls"`.
    pub lsp: std::collections::BTreeMap<String, crate::servers::CustomServer>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateSettings {
    pub url: String,
    pub check: bool,
}

/// Wyven's releases on GitHub (the newest one's update.json).
pub const OFFICIAL_UPDATES: &str = "https://github.com/Colniro/wyven/releases/latest/download/update.json";

/// The project page (issues for bug reports).
pub const PROJECT_URL: &str = "https://github.com/Colniro/wyven";

impl UpdateSettings {
    /// Where to look for updates: the set address, the official releases when empty, none
    /// when "off".
    pub fn source(&self) -> Option<String> {
        match self.url.trim() {
            "" => Some(OFFICIAL_UPDATES.to_string()),
            u if u.eq_ignore_ascii_case("off") || u.eq_ignore_ascii_case("none") => None,
            u => Some(u.to_string()),
        }
    }
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self { url: String::new(), check: true }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AiSettings {
    pub enabled: bool,
    pub provider: String,
    pub local_model: String,
    pub model: String,
    pub delay_ms: u64,
    pub show_after_ms: u64,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: "local".into(),
            local_model: wyven_ai::DEFAULT_LOCAL_MODEL.into(),
            model: "haiku".into(),
            delay_ms: 400,
            show_after_ms: 4000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalSettings {
    pub shell: String,
    pub args: Vec<String>,
    pub height: f32,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self { shell: String::new(), args: Vec::new(), height: 35.0 }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FontSettings {
    pub family: String,
    pub size: f32,
    pub line_height: f32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EditorSettings {
    pub tab_width: usize,
    pub indent: String,
    pub auto_complete: bool,
    pub auto_save: bool,
    pub auto_close: bool,
    pub hints_delay_ms: u64,
    pub brace_new_line: String,
    pub bracket_colors: bool,
    pub colored_comments: bool,
    pub runtime_checks: bool,
    pub auto_usings: bool,
    pub indent_guides: bool,
    pub color_preview: bool,
    pub auto_save_delay_ms: u64,
    pub hover: bool,
    pub minimap: String,
    pub sticky_scroll: bool,
    pub word_wrap: bool,
    pub inlay_hints: bool,
    pub code_lens: bool,
    pub format_on_save: bool,
    pub lint: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiSettings {
    pub font_scale: f32,
    pub explorer_width: f32,
    pub show_metrics: bool,
    /// Explorer and activity bar hidden; they float in over the code at the left edge.
    pub compact: bool,
    /// Font of the interface (tabs, explorer, menus, status bar); empty = the code font.
    pub font_family: String,
    /// Short movements (popups, the compact side bar, wheel scrolling); never while typing.
    pub animations: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            font: FontSettings::default(),
            editor: EditorSettings::default(),
            ui: UiSettings::default(),
            terminal: TerminalSettings::default(),
            ai: AiSettings::default(),
            update: UpdateSettings::default(),
            lsp: Default::default(),
        }
    }
}

impl Default for FontSettings {
    fn default() -> Self {
        Self { family: String::new(), size: 14.0, line_height: 1.5 }
    }
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self { tab_width: 4, indent: "spaces".into(), auto_complete: true, auto_save: true, auto_close: true, hints_delay_ms: 4000, brace_new_line: "csharp".into(), bracket_colors: true, colored_comments: true, runtime_checks: true, auto_usings: true, indent_guides: true, color_preview: true, auto_save_delay_ms: 1000, hover: true, minimap: "blocks".into(), sticky_scroll: true, word_wrap: false, inlay_hints: true, code_lens: true, format_on_save: false, lint: true }
    }
}

impl Default for UiSettings {
    fn default() -> Self {
        Self { font_scale: 0.93, explorer_width: 30.0, show_metrics: false, compact: false, font_family: "Segoe UI".into(), animations: true }
    }
}

impl Settings {
    /// Parses settings text. Out-of-range numbers are clamped instead of rejected.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut s: Settings = toml::from_str(text).map_err(|e| e.to_string())?;
        s.font.size = s.font.size.clamp(6.0, 48.0);
        s.font.line_height = s.font.line_height.clamp(1.0, 3.0);
        s.editor.tab_width = s.editor.tab_width.clamp(1, 16);
        s.ui.font_scale = s.ui.font_scale.clamp(0.6, 1.5);
        s.ui.explorer_width = s.ui.explorer_width.clamp(12.0, 80.0);
        s.terminal.height = s.terminal.height.clamp(15.0, 85.0);
        Ok(s)
    }

    /// `"\t"` or the right number of spaces for files without own indentation.
    pub fn indent_unit(&self) -> String {
        match self.editor.indent.to_lowercase().as_str() {
            "tabs" | "tab" => "\t".into(),
            _ => " ".repeat(self.editor.tab_width),
        }
    }
}

pub fn path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("settings.toml"))
}

/// Creates the settings file with the template if it does not exist yet.
pub fn ensure_file() -> Option<PathBuf> {
    let path = path()?;
    if !path.exists() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, TEMPLATE) {
            log::warn!("cannot create {}: {e}", path.display());
        }
    }
    Some(path)
}

pub fn modified() -> Option<SystemTime> {
    std::fs::metadata(path()?).and_then(|m| m.modified()).ok()
}

/// Reads the settings file. On error the message says what is wrong (with line number).
pub fn load() -> Result<Settings, String> {
    let Some(path) = ensure_file() else { return Ok(Settings::default()) };
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    Settings::parse(text)
}

/// Changes the `theme = "…"` line in the settings file, keeping everything else as it is.
pub fn store_theme(name: &str) -> Result<(), String> {
    store_value(None, "theme", &format!("\"{name}\""))
}

/// Sets `key = value` (value as TOML, e.g. `"\"bar\""`) in `[table]` or at the top level,
/// keeping comments and everything else as it is.
pub fn store_value(table: Option<&str>, key: &str, value: &str) -> Result<(), String> {
    let path = ensure_file().ok_or("no config folder")?;
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let new = replace_value(&text, table, key, value);
    std::fs::write(&path, new).map_err(|e| e.to_string())
}

fn replace_value(text: &str, table: Option<&str>, key: &str, value: &str) -> String {
    let line = format!("{key} = {value}");
    let mut found = false;
    // None = top level; Some(name) = inside [name].
    let mut current: Option<String> = None;
    let mut header_at: Option<usize> = None;
    let mut out: Vec<String> = Vec::new();
    for l in text.lines() {
        let t = l.trim_start();
        if let Some(rest) = t.strip_prefix('[') {
            current = Some(rest.split(']').next().unwrap_or("").trim().to_string());
            if current.as_deref() == table {
                header_at = Some(out.len());
            }
        }
        let is_key = t.strip_prefix(key).is_some_and(|r| r.trim_start().starts_with('='));
        if !found && is_key && current.as_deref() == table {
            out.push(line.clone());
            found = true;
        } else {
            out.push(l.to_string());
        }
    }
    if !found {
        match (table, header_at) {
            (None, _) => out.insert(0, line),
            (Some(_), Some(i)) => out.insert(i + 1, line),
            (Some(t), None) => {
                out.push(String::new());
                out.push(format!("[{t}]"));
                out.push(line);
            }
        }
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_parses_to_defaults() {
        assert_eq!(Settings::parse(TEMPLATE).unwrap(), Settings::default());
    }

    #[test]
    fn missing_keys_use_defaults_and_typos_are_reported() {
        let s = Settings::parse("theme = \"hell\"\n[font]\nsize = 16\n").unwrap();
        assert_eq!(s.theme, "hell");
        assert_eq!(s.font.size, 16.0);
        assert_eq!(s.editor.tab_width, 4);
        let err = Settings::parse("[font]\nsitze = 16\n").unwrap_err();
        assert!(err.contains("sitze"), "{err}");
    }

    #[test]
    fn windows_shell_path_example_is_valid_toml() {
        let s = Settings::parse("[terminal]\nshell = 'C:\\Program Files\\Git\\bin\\bash.exe'\n").unwrap();
        assert_eq!(s.terminal.shell, r"C:\Program Files\Git\bin\bash.exe");
    }

    #[test]
    fn numbers_are_clamped() {
        let s = Settings::parse("[font]\nsize = 200\n[editor]\ntab_width = 0\n").unwrap();
        assert_eq!((s.font.size, s.editor.tab_width), (48.0, 1));
    }

    #[test]
    fn theme_line_is_replaced_in_place() {
        let text = "# Kommentar\ntheme = \"dunkel\"\n\n[font]\nsize = 14\n";
        let theme = |t: &str, n: &str| replace_value(t, None, "theme", &format!("\"{n}\""));
        assert_eq!(theme(text, "hell"), "# Kommentar\ntheme = \"hell\"\n\n[font]\nsize = 14\n");
        assert_eq!(theme("[font]\nsize = 14\n", "hell"), "theme = \"hell\"\n[font]\nsize = 14\n");
    }

    #[test]
    fn table_values_are_replaced_or_added() {
        let text = "theme = \"dark\"\n[editor]\ntab_width = 4\nminimap = \"blocks\"\n";
        let set = |t: &str, v: &str| replace_value(t, Some("editor"), "minimap", v);
        assert_eq!(set(text, "\"bar\""), "theme = \"dark\"\n[editor]\ntab_width = 4\nminimap = \"bar\"\n");
        assert_eq!(
            set("[editor]\ntab_width = 4\n", "\"off\""),
            "[editor]\nminimap = \"off\"\ntab_width = 4\n"
        );
        assert_eq!(set("theme = \"dark\"\n", "\"off\""), "theme = \"dark\"\n\n[editor]\nminimap = \"off\"\n");
        // A key of the same name in another table stays untouched.
        let other = "[font]\nminimap = 1\n[editor]\n";
        assert_eq!(set(other, "\"bar\""), "[font]\nminimap = 1\n[editor]\nminimap = \"bar\"\n");
    }
}
